use super::*;
use crate::chart::ChartResult;
use crate::product::performance_analysis::{Group, PlotOptions};
use std::{collections::hash_map::RandomState, hash::BuildHasher};
use workspace::{compact_button, menu_item};
mod statistics;

fn default_export_filename(mouse_name: &str) -> String {
    let name: String = mouse_name
        .chars()
        .map(|ch| {
            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let name = name.trim_matches(|ch: char| ch.is_whitespace() || ch == '.');
    let name = if name.is_empty() { "Mouse" } else { name };
    const CODE_CHARACTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let code = loop {
        let mut random = RandomState::new().hash_one(mouse_name);
        let code: String = (0..4)
            .map(|_| {
                let ch = CODE_CHARACTERS[(random % CODE_CHARACTERS.len() as u64) as usize];
                random /= CODE_CHARACTERS.len() as u64;
                ch as char
            })
            .collect();
        if code.bytes().any(|ch| ch.is_ascii_uppercase())
            && code.bytes().any(|ch| ch.is_ascii_digit())
        {
            break code;
        }
    };
    format!("{name}_{code}.json")
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Destination {
    Primary,
    Comparison,
    Query,
    Output,
    Basis,
}

pub(super) struct FileContext {
    pub operation: u64,
    pub epoch: u64,
    pub source: u64,
    pub request: Option<u64>,
    pub pane: workspace::model::PaneDescriptor,
    pub destination: Destination,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct RangeEditorContext {
    source: u64,
    generation: u64,
    logical: bool,
    range: Option<(f64, f64)>,
}

#[derive(Default)]
pub(super) struct PlotMotion {
    started: Option<std::time::Instant>,
    from: f32,
}

impl PlotMotion {
    pub fn begin(&mut self, now: std::time::Instant) {
        self.from = if self.started.is_some() {
            self.opacity(now)
        } else {
            0.78
        };
        self.started = Some(now);
    }

    pub fn opacity(&self, now: std::time::Instant) -> f32 {
        let Some(started) = self.started else {
            return 1.0;
        };
        let progress = (now.saturating_duration_since(started).as_secs_f32() / 0.2).min(1.0);
        self.from + (1.0 - self.from) * (1.0 - (1.0 - progress).powi(3))
    }

    pub fn advance(&mut self, now: std::time::Instant) -> (f32, bool) {
        let opacity = self.opacity(now);
        if self
            .started
            .is_some_and(|start| now.saturating_duration_since(start) >= Duration::from_millis(200))
        {
            self.cancel();
        }
        (opacity, self.started.is_some())
    }

    pub fn cancel(&mut self) {
        self.started = None;
    }
}

impl GpuiHost {
    pub(super) fn pane_options(&self, pane: workspace::model::PaneDescriptor) -> PlotOptions {
        let metric = pane.spec.metric;
        let mut options = self
            .workspace
            .detail_options
            .get(&(pane.id, pane.spec))
            .copied()
            .or_else(|| {
                self.settings
                    .performance_plot_preferences
                    .plot_options(pane.id.plot_preference_pane(), pane.spec)
            })
            .unwrap_or_else(|| PlotOptions::for_metric(metric));
        if options.gaps
            && let Some(analysis) = &self.workspace.analysis
            && options.gap_dataset.is_none_or(|key| {
                self.workspace.hidden_datasets.contains(&key) || !analysis
                    .input
                    .datasets
                    .iter()
                    .any(|(candidate, _)| *candidate == key)
            })
        {
            options.gap_dataset = analysis.input.datasets.iter()
                .find(|(key, _)| !self.workspace.hidden_datasets.contains(key))
                .map(|(key, _)| *key);
        }
        options
    }

    pub(super) fn detail_options(&self, metric: usize) -> PlotOptions {
        let mut pane = self.workspace.model.active();
        pane.spec.metric = metric;
        self.pane_options(pane)
    }

    pub(super) fn select_pane_plot(
        &mut self,
        origin: workspace::model::PaneId,
        spec: crate::product::performance_layout::PlotSpec,
    ) {
        use crate::product::performance_layout::ChartLayoutMode;
        if !spec.valid() || !self.layout_configurable() {
            return;
        }
        if self
            .workspace
            .model
            .visible()
            .any(|pane| pane.id == origin && pane.spec == spec)
        {
            self.workspace.plot_menu = None;
            self.workspace.detail_menu = false;
            return;
        }
        if self.workspace.model.is_detail() {
            self.open_detail_selection(origin, spec);
            return;
        }
        match (self.workspace.model.mode, origin) {
            (ChartLayoutMode::Single, workspace::model::PaneId::Single) => {
                self.settings.performance_layout.single = spec
            }
            (ChartLayoutMode::DualStacked, workspace::model::PaneId::Upper) => {
                self.settings.performance_layout.upper = spec
            }
            (ChartLayoutMode::DualStacked, workspace::model::PaneId::Lower) => {
                self.settings.performance_layout.lower = spec
            }
            _ => {
                self.open_detail_selection(origin, spec);
                return;
            }
        }
        self.reconfigure_workspace();
        self.workspace.plot_menu = None;
        self.workspace.detail_menu = false;
        self.save_settings();
    }

    pub(super) fn open_plot_detail(&mut self, metric: usize, histogram: bool) {
        let spec = crate::product::performance_layout::PlotSpec { metric, histogram };
        if !spec.valid() {
            return;
        }
        if self.workspace.model.mode == crate::product::performance_layout::ChartLayoutMode::Single
        {
            self.select_pane_plot(workspace::model::PaneId::Single, spec);
            return;
        }
        let origin = if self.workspace.model.is_detail() {
            self.workspace.model.active().id
        } else {
            self.workspace
                .model
                .roots()
                .find(|pane| pane.spec == spec)
                .unwrap_or(self.workspace.model.active())
                .id
        };
        self.open_detail_selection(origin, spec);
    }

    pub(super) fn open_pane_detail(&mut self, origin: workspace::model::PaneId) {
        let pane = self.workspace.model.roots().find(|pane| pane.id == origin);
        if let Some(pane) = pane {
            self.open_detail_selection(origin, pane.spec);
        }
    }

    fn open_detail_selection(
        &mut self,
        origin: workspace::model::PaneId,
        selected: crate::product::performance_layout::PlotSpec,
    ) {
        if !self.layout_configurable() || self.workspace.analysis.is_none() {
            self.workspace.range_error = Some(
                self.text(
                    "请先暂停采集，再打开图表详情。",
                    "Pause capture to open plot detail.",
                )
                .into(),
            );
            return;
        }
        let Some(source) = self.workspace.model.roots().find(|pane| pane.id == origin) else {
            return;
        };
        let mut next = self.workspace.model.clone();
        if !next.open_detail(origin, selected) { return; }
        self.save_detail_view();
        let slot = source.slot;
        let previous = self.workspace.model.pane(slot).unwrap_or(source).spec;
        let inherited = (previous == selected)
            .then(|| {
                self.workspace_plot_views(slot)
                    .first()
                    .map(|view| view.borrow().saved_viewport())
                    .filter(|saved| saved.is_fixed())
            })
            .flatten();
        if previous != selected {
            let pane = &mut self.workspace.panes[slot];
            if previous == source.spec && pane.retained.is_none() {
                pane.retained = pane.result.clone();
            }
            self.runtime.borrow().worker.remove_view(slot);
            pane.target = None;
            pane.failure = None;
            pane.remember();
            for view in pane.views.drain(..) {
                view.borrow_mut().close();
            }
            self.clear_analysis_interaction();
        }
        self.workspace.model = next;
        self.workspace.scheduled = None;
        let key = (origin, selected, self.logical);
        let mut saved = inherited
            .or_else(|| self.workspace.detail_viewports.get(&key).copied())
            .filter(|saved| !selected.prefers_global_detail() || saved.is_fixed());
        let preset = self.initial_workspace_preset(self.workspace.model.active());
        for view in self.workspace_plot_views(slot) {
            let mut view = view.borrow_mut();
            if let Some(viewport) = saved {
                view.restore_viewport(viewport);
            } else if let Some(preset) = preset {
                workspace::apply_plot_preset(&mut view, preset);
            }
            saved = Some(view.saved_viewport());
        }
        self.workspace.detail_menu = false;
        self.workspace.plot_menu = None;
        self.workspace.gap_help = None;
        self.workspace.range_error = None;
        self.clear_analysis_hover();
        self.workspace.motion.begin(std::time::Instant::now());
    }

    pub(super) fn show_plot_overview(&mut self) {
        if !self.workspace.model.is_detail() {
            return;
        }
        self.save_detail_view();
        let current = self.workspace.model.active();
        let root = self.workspace.model.root(current.slot).unwrap();
        if current.spec != root.spec {
            let pane = &mut self.workspace.panes[current.slot];
            self.runtime.borrow().worker.remove_view(current.slot);
            pane.target = None;
            pane.failure = None;
            pane.remember();
            for view in pane.views.drain(..) {
                view.borrow_mut().close();
            }
            self.clear_analysis_interaction();
        }
        self.workspace.model.home();
        self.workspace.scheduled = None;
        // Hidden panes can finish while detail owns the layout. Their CPU
        // result advances, but apply_workspace_pane intentionally leaves the
        // hidden ChartView alone. Rebind it on reveal: an unchanged target
        // will not produce another worker completion to do this for us.
        for slot in 0..crate::chart::trial::MAX_DEMANDS {
            let pane = &self.workspace.panes[slot];
            if let Some(result) = pane.result.clone()
                && pane.target.as_ref().is_some_and(|target| result.eligible_for(target))
            {
                self.apply_workspace_pane(slot, result);
            }
        }
        if let Some(viewport) = self
            .workspace
            .overview_viewports
            .get(&(root.id, root.spec, self.logical))
            .copied()
        {
            for view in self.workspace_plot_views(root.slot) {
                view.borrow_mut().restore_viewport(viewport);
            }
        }
        self.workspace.detail_menu = false;
        self.workspace.plot_menu = None;
        self.workspace.gap_help = None;
        self.clear_analysis_hover();
        self.workspace.motion.begin(std::time::Instant::now());
    }

    pub(super) fn save_detail_view(&mut self) {
        let model = self.workspace.model.clone();
        for pane in model.visible() {
            if let Some(view) = self.workspace_plot_views(pane.slot).first() {
                // A requested basis can still be waiting for its CPU result.
                // Save the viewport under the basis it actually belongs to.
                let logical = self.workspace.panes[pane.slot].result.as_ref().map_or(
                    self.logical,
                    |result| {
                        result.request.parameters.time_basis == clicksync_chart::TimeBasis::Logical
                    },
                );
                let key = (pane.id, pane.spec, logical);
                let viewport = view.borrow().saved_viewport();
                if model.is_detail() {
                    self.workspace.detail_viewports.insert(key, viewport);
                } else {
                    self.workspace.overview_viewports.insert(key, viewport);
                }
            }
        }
    }

    fn retire_plot_views(&mut self) {
        let analysis = self.workspace.analysis.take();
        let latest = self.workspace.latest.take();
        self.workspace.retire(&self.runtime.borrow());
        self.workspace.analysis = analysis;
        self.workspace.latest = latest;
    }

    pub(super) fn clear_analysis_hover(&mut self) {
        self.cancel_analysis_pointer();
        self.workspace.inspection = Default::default();
        self.workspace.link = None;
        self.workspace.selected_point = None;
        for view in self.all_plot_views() {
            let mut view = view.borrow_mut();
            view.set_inspection_mode(crate::chart_view::InspectionMode::Hidden);
            view.clear_hover();
            view.clear_link();
            view.clear_linked_value_reveal();
        }
    }

    pub(super) fn set_analysis_range(&mut self, start: f64, end: f64) {
        if self.workspace.analysis.is_none() || self.lock.locked() {
            return;
        }
        if !start.is_finite() || !end.is_finite() || start < 0.0 || end < start {
            self.workspace.range_error = Some(
                self.text(
                    "范围需要有效的非负起点和不小于起点的终点。",
                    "Use a non-negative start and an end at or after the start.",
                )
                .into(),
            );
            return;
        }
        if self
            .workspace
            .analysis
            .as_ref()
            .and_then(|analysis| analysis.range)
            == Some((start, end))
        {
            self.workspace.range_error = None;
            return;
        }
        if let Some(analysis) = &mut self.workspace.analysis {
            analysis.range = Some((start, end));
        }
        self.workspace.range_error = None;
        self.workspace.overview_viewports.clear();
        self.workspace.detail_viewports.clear();
        self.invalidate_analysis();
    }

    pub(super) fn invalidate_analysis(&mut self) {
        for pane in &mut self.workspace.panes {
            pane.target = None;
            pane.retained = None;
        }
        self.sync_trajectory_gap_marks();
        self.clear_analysis_interaction();
    }

    pub(super) fn clear_analysis_interaction(&mut self) {
        self.clear_analysis_hover();
        self.clear_analysis_query();
    }

    fn changed_analysis_layers(&mut self) {
        // A new presentation will rebind the locked source index to the same report.
        self.sync_trajectory_gap_marks();
        if !self.workspace.inspection.is_locked() {
            self.clear_analysis_hover();
        }
        self.clear_analysis_query();
    }

    fn clear_analysis_query(&mut self) {
        self.query = None;
        self.query_request = None;
        self.workspace.file_epoch += 1;
    }

    pub(super) fn clear_analysis_range(&mut self) {
        if let Some(analysis) = &mut self.workspace.analysis {
            analysis.range = None;
        }
        self.workspace.range_error = None;
        self.workspace.detail_editor_context = None;
        self.workspace.overview_viewports.clear();
        self.workspace.detail_viewports.clear();
        for view in self.plot_views() {
            view.borrow_mut().fit_trajectory();
        }
        self.invalidate_analysis();
    }

    fn initialize_detail_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workspace.detail_editors.is_empty() {
            return;
        }
        for index in 0..2 {
            let field = cx.new(|cx| {
                let mut field = editor::TextInput::new(cx, "");
                field.kind = editor::InputKind::Decimal;
                field.compact = true;
                field
            });
            let focus = field.read(cx).focus_handle.clone();
            cx.on_blur(&focus, window, |host, window, cx| {
                if host.workspace.model.detailed()
                    && !host
                        .workspace
                        .detail_editors
                        .iter()
                        .any(|field| field.read(cx).focus_handle.is_focused(window))
                {
                    host.commit_analysis_editors(cx);
                    cx.notify();
                }
            })
            .detach();
            cx.subscribe_in(
                &field,
                window,
                move |host: &mut Self, _, event, window, cx| {
                    match event {
                        editor::EditEvent::Submit => {
                            host.commit_analysis_editors(cx);
                            host.focus.focus(window);
                        }
                        editor::EditEvent::Cancel => {
                            let value = host
                                .workspace
                                .analysis
                                .as_ref()
                                .and_then(|analysis| analysis.range)
                                .map(|range| if index == 0 { range.0 } else { range.1 })
                                .map(|value| format!("{value:.3}"))
                                .unwrap_or_default();
                            host.workspace.detail_editors[index]
                                .update(cx, |field, cx| field.set_value(&value, cx));
                            host.focus.focus(window);
                        }
                        editor::EditEvent::Traverse(_) => {
                            host.workspace.detail_editors[1 - index]
                                .read(cx)
                                .focus_handle
                                .focus(window);
                        }
                    }
                    cx.stop_propagation();
                    cx.notify();
                },
            )
            .detach();
            self.workspace.detail_editors.push(field);
        }
    }

    fn commit_analysis_editors(&mut self, cx: &mut Context<Self>) {
        if self.workspace.analysis.is_none() || self.lock.locked() {
            return;
        }
        if self
            .workspace
            .detail_editors
            .iter()
            .all(|field| field.read(cx).content.is_empty())
        {
            if self
                .workspace
                .analysis
                .as_ref()
                .is_some_and(|a| a.range.is_some())
            {
                self.clear_analysis_range();
            }
            self.workspace.range_error = None;
            return;
        }
        let values: Vec<_> = self
            .workspace
            .detail_editors
            .iter()
            .enumerate()
            .map(|(index, field)| {
                let field = field.read(cx);
                if index == 0 && field.content.is_empty() {
                    Ok(0.0)
                } else {
                    field.content.parse::<f64>()
                }
            })
            .collect();
        if let [Ok(start), Ok(end)] = values.as_slice() {
            self.set_analysis_range(*start, *end);
        } else if self
            .workspace
            .detail_editors
            .iter()
            .any(|field| !field.read(cx).content.is_empty())
        {
            self.workspace.range_error = Some(
                self.text("请输入有效的时间范围。", "Enter a valid time range.")
                    .into(),
            );
        }
    }

    pub(super) fn render_plot_detail(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.initialize_detail_editors(window, cx);
        let analysis_available = self.workspace.analysis.is_some() && !self.lock.locked();
        let palette = design::Palette::for_theme(self.settings.dark);
        let range = self
            .workspace
            .analysis
            .as_ref()
            .and_then(|analysis| analysis.range);
        let editor_context = RangeEditorContext {
            source: self.import_identity,
            generation: self
                .workspace
                .analysis
                .as_ref()
                .map_or(0, |a| a.input.generation),
            logical: self.logical,
            range,
        };
        let sync_editors = self.workspace.detail_editor_context != Some(editor_context);
        self.workspace.detail_editor_context = Some(editor_context);
        let spec = self.workspace.model.active().spec;
        let metric = spec.metric;
        let histogram = spec.histogram;
        let (quantity, chinese, english) = crate::product::plot_metric(metric, histogram);
        let options = self.detail_options(metric);
        let heading = div()
            .min_h(px(30.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .font_family(design::DISPLAY_FONT)
                    .text_size(px(20.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(format!(
                        "{}{}",
                        self.text(chinese, english),
                        if histogram {
                            self.text("分布", " distribution")
                        } else {
                            ""
                        }
                    )),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(palette.muted))
                    .child(crate::chart::labels::Unit::metric(quantity).symbol()),
            );
        let mut display = div().flex().flex_col().gap(px(6.0));
        let mut toolbar = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .flex_wrap()
            .py(px(2.0));
        let mut basis = div().flex().items_center().gap(px(4.0));
        for (logical, label) in [
            (false, self.text("采集时间", "Capture time")),
            (true, self.text("会话时间", "Session time")),
        ] {
            basis = basis.child(
                workspace::view_preset_button(
                    format!("detail-basis-{logical}"),
                    label,
                    palette,
                    self.logical == logical,
                    analysis_available && !self.file_busy,
                )
                .on_click(cx.listener(move |host, _, _, cx| {
                    if analysis_available && host.logical != logical {
                        host.toggle_analysis_basis();
                        cx.notify();
                    }
                })),
            );
        }
        toolbar = toolbar.child(basis);
        for (index, label) in [(0, self.text("从", "From")), (1, self.text("至", "To"))] {
            let field = self.workspace.detail_editors[index].clone();
            let value = range
                .map(|range| if index == 0 { range.0 } else { range.1 })
                .map(|value| format!("{value:.3}"))
                .unwrap_or_default();
            field.update(cx, |field, cx| {
                field.palette = palette;
                field.enabled = analysis_available && !self.file_busy;
                field.set_placeholder(if index == 0 {
                    "0"
                } else if self.settings.english {
                    "End"
                } else {
                    "结束"
                });
                if sync_editors && field.content.as_ref() != value {
                    field.set_value(&value, cx);
                }
            });
            toolbar = toolbar.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .flex_shrink_0()
                    .text_size(px(12.0))
                    .text_color(rgb(palette.muted))
                    .child(label)
                    .child(div().w(px(88.0)).px(px(4.0)).child(field))
                    .child("ms"),
            );
        }
        let can_clear_range = self
            .workspace
            .analysis
            .as_ref()
            .is_some_and(|analysis| analysis.range.is_some())
            || self
                .workspace
                .detail_editors
                .iter()
                .any(|field| !field.read(cx).content.is_empty());
        toolbar = toolbar.child(
            compact_button(
                "detail-clear-range",
                self.text("重置范围", "Reset range"),
                palette,
                false,
                can_clear_range,
            )
            .on_click(cx.listener(move |host, _, _, cx| {
                if can_clear_range {
                    host.clear_analysis_range();
                    cx.notify();
                }
            })),
        );
        if !histogram {
            let trajectory = METRICS[metric].0 == clicksync_chart::Metric::Trajectory;
            for (id, chinese, english, selected) in [
                (0, "连线", "Lines", options.lines),
                (1, "采样线", "Stems", options.stems),
                (2, "趋势线", "Trend", options.trend),
            ] {
                if trajectory || (id == 2 && !matches!(metric, 0 | 1 | 5 | 17)) {
                    continue;
                }
                let toggle = workspace::toggle_row(
                    format!("detail-option-{id}"),
                    self.text(chinese, english),
                    palette,
                    selected,
                    true,
                )
                .on_click(cx.listener(move |host, _, _, cx| {
                    host.toggle_detail_option(metric, id);
                    cx.notify();
                }));
                display = display.child(toggle);
            }
            display = display.child(self.long_gap_control(self.workspace.model.active(), options.gaps, palette, cx));
            if options.gaps
                && let Some(analysis) = &self.workspace.analysis
                && analysis.input.datasets.len() > 1
                && let Some(key) = options.gap_dataset
            {
                let keys: Vec<_> = analysis
                    .input
                    .datasets
                    .iter()
                    .map(|(key, _)| *key)
                    .filter(|key| !self.workspace.hidden_datasets.contains(key))
                    .collect();
                let (series, _) = self.mark_series(key, palette);
                let next_key = keys.iter()
                    .position(|candidate| *candidate == key)
                    .filter(|_| keys.len() > 1)
                    .map(|i| keys[(i + 1) % keys.len()]);
                let target = compact_button(
                    "detail-gap-target",
                    format!("{} {series}", self.text("标记数据组", "Gap dataset")),
                    palette,
                    false,
                    next_key.is_some(),
                )
                .on_click(cx.listener(move |host, _, _, cx| {
                    let Some(next_key) = next_key else { return };
                    let mut options = host.detail_options(metric);
                    options.gap_dataset = Some(next_key);
                    let pane = host.workspace.model.active();
                    host.workspace.detail_options.insert((pane.id, pane.spec), options);
                    host.changed_analysis_layers();
                    cx.notify();
                }));
                #[cfg(feature = "ui-restoration-probe")]
                let target = target.relative().child(probe::control_bounds(
                    self.workspace.gap_dataset_control.clone(),
                ));
                display = display.child(target);
            }
        } else {
            let pane = self.workspace.model.active();
            let preference_pane = pane.id.plot_preference_pane();
            let spec = self.pane_histogram_spec(pane);
            let mut scales = div().flex().gap(px(4.0));
            for (percent, label) in [
                (true, self.text("占比 %", "Share %")),
                (false, self.text("样本数", "Samples")),
            ] {
                let scale = if percent {
                    clicksync_chart::HistogramScale::Percent
                } else {
                    clicksync_chart::HistogramScale::Count
                };
                let button = workspace::view_preset_button(
                    format!("histogram-scale-{percent}"),
                    label,
                    palette,
                    spec.scale == scale,
                    true,
                )
                .flex_1()
                .on_click(cx.listener(move |host, _, _, cx| {
                    if spec.scale != scale {
                        host.workspace.histogram_specs.insert(
                            (pane.id, metric),
                            clicksync_chart::HistogramSpec { scale, ..spec },
                        );
                        host.settings.performance_plot_preferences
                            .set_histogram_scale(preference_pane, pane.spec, scale.into());
                        host.save_settings();
                        host.clear_analysis_interaction();
                        cx.notify();
                    }
                }));
                #[cfg(feature = "ui-restoration-probe")]
                let button = button.relative().child(probe::control_bounds(
                    self.workspace.histogram_scale_controls[usize::from(!percent)].clone(),
                ));
                scales = scales.child(button);
            }
            display = display.child(scales);
            let locked = matches!(spec.policy, clicksync_chart::HistogramPolicy::Fixed(_));
            let ready = locked || self.presented_histogram_layout(metric).is_some();
            let toggle = workspace::toggle_row(
                "histogram-policy",
                self.text("锁定分箱", "Lock bins"),
                palette,
                locked,
                ready,
            )
            .on_click(cx.listener(move |host, _, _, cx| {
                if ready {
                    host.toggle_histogram_policy(metric);
                    cx.notify();
                }
            }));
            #[cfg(feature = "ui-restoration-probe")]
            let toggle = toggle.relative().child(probe::control_bounds(
                self.workspace.histogram_policy_control.clone(),
            ));
            display = display.child(toggle);
        }
        let can_fit = !self.lock.locked()
            && self.runtime.borrow().pending_action().is_none()
            && self.analysis_chart().is_some();
        let preset = self
            .analysis_chart()
            .and_then(|chart| chart.borrow().view_preset());
        let slot = self.workspace.model.active().slot;
        display = display.child(
            workspace::view_preset_button(
                "detail-fit",
                self.text("全局视图", "Global view"),
                palette,
                preset == Some(ViewPreset::Global),
                can_fit,
            )
            .on_click(cx.listener(move |host, _, _, cx| {
                if can_fit {
                    host.fit_workspace_pane(slot, ViewPreset::Global, cx);
                }
            })),
        );
        if spec.supports_focus() {
            display = display.child(
                workspace::view_preset_button(
                    "detail-focus-values",
                    self.text("主体视图", "Focus view"),
                    palette,
                    preset == Some(ViewPreset::Focus),
                    can_fit,
                )
                .on_click(cx.listener(move |host, _, _, cx| {
                    if can_fit {
                        host.fit_workspace_pane(slot, ViewPreset::Focus, cx);
                    }
                })),
            );
        }
        let chart = self.pane_canvas(self.workspace.model.active(), cx);
        let mut interaction_help = self.text(
            "拖动平移 · 滚轮缩放\nShift + 滚轮：仅缩放横轴\nCtrl + 滚轮：仅缩放纵轴\n双击查看全局",
            "Drag to pan · Scroll to zoom\nShift + scroll: X axis only\nCtrl + scroll: Y axis only\nDouble-click for global view",
        ).to_owned();
        if METRICS[metric].0 == clicksync_chart::Metric::Trajectory {
            interaction_help = self
                .text(
                    "拖动平移 · 滚轮等比缩放\n双击查看全局",
                    "Drag to pan · Scroll to zoom equally\nDouble-click for global view",
                )
                .to_owned();
        }
        if histogram {
            interaction_help.push_str(self.text(
                "\n点柱子固定详情 · 再点或按 Esc 取消",
                "\nClick a bar to pin its details. Click again or press Esc to unpin.",
            ));
        } else if self.workspace.model.is_detail() {
            interaction_help.push_str(self.text(
                "\n单击锁定，再点解锁 · Esc 解锁或返回",
                "\nClick to lock, click again to unlock\nEsc to unlock or return",
            ));
        }
        let inspector = div()
            .id("detail-inspector")
            .w(px(232.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(22.0))
            .pl(px(20.0))
            .pt(px(8.0))
            .border_l_1()
            .border_color(rgb(palette.hairline))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(12.0))
                    .child(self.workspace_statistics_readout())
                    .when(
                        options.gaps
                            && !histogram
                            && METRICS[metric].0 != clicksync_chart::Metric::Trajectory,
                        |panel| panel.child(self.workspace_gap_readout(cx)),
                    ),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(palette.hairline))
                    .pt(px(14.0))
                    .child(
                        div()
                            .mb(px(10.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(self.text("图层与视野", "Layers & view")),
                    )
                    .child(display),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(22.0))
                    .text_color(rgb(palette.muted))
                    .child(interaction_help),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_x(px(12.0))
                    .child(heading)
                    .child(self.analysis_legend(metric, cx).min_w_0())
                    .child(self.report_mark_strip(window, cx))
                    .child(self.report_mark_controls(cx)),
            )
            .child(toolbar.min_h(px(40.0)).flex_shrink_0())
            .when_some(self.workspace.range_error.clone(), |row, message| {
                row.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(rgb(0xb04758))
                        .child(message),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(18.0))
                    .child(chart)
                    .child(inspector),
            )
    }

    fn detail_statistics_current(&self, result: &ChartResult, metric: usize) -> bool {
        // Style and bin changes do not change the statistics of the fixed input.
        let mut parameters = self.settings.parameters(
            metric,
            self.workspace.model.active().spec.histogram,
            self.logical,
            self.parameter_version,
        );
        parameters.histogram = result.request.parameters.histogram;
        result.request.source_version == self.import_identity
            && result.request.parameters == parameters
            && result.request.secondary_metric
                == crate::product::secondary_metric(
                    metric,
                    self.workspace.model.active().spec.histogram,
                )
            && self.workspace.analysis.as_ref().is_some_and(|analysis| {
                Arc::ptr_eq(&result.request.prefix, &analysis.input)
                    && result.request.analysis.as_ref().and_then(|a| a.range) == analysis.range
                    && result
                        .request
                        .dataset_cpi
                        .iter()
                        .enumerate()
                        .all(|(side, (key, cpi))| *cpi == self.performance_cpi(*key, side))
            })
    }

    pub(super) fn detail_gap_values(&self) -> Option<(usize, crate::chart::gaps::GapStatistics)> {
        if !self.workspace.model.detailed() {
            return None;
        }
        let metric = self.workspace.model.active().spec.metric;
        let options = self.detail_options(metric);
        if !options.gaps || self.workspace.model.active().spec.histogram
            || METRICS[metric].0 == clicksync_chart::Metric::Trajectory
        {
            return None;
        }
        let key = options.gap_dataset?;
        let views = self.workspace_plot_views(self.workspace.model.active().slot);
        if views.iter().any(|view| view.borrow().capacity_blocked()) {
            return None;
        }
        let primary = views.first()?.borrow();
        for view in &views {
            let view = view.borrow();
            if view.dataset_key() != key || !view.can_overlay(&primary) {
                continue;
            }
            let result = view.presented_result()?;
            if !self.detail_statistics_current(&result, metric)
                || !result.request.analysis.as_ref().is_some_and(|analysis| {
                    analysis.options.gaps && analysis.options.gap_dataset == Some(key)
                })
            {
                return None;
            }
            let group = result
                .datasets
                .iter()
                .position(|dataset| dataset.device_key == key)?;
            return Some((group, view.visible_gap_statistics()?));
        }
        None
    }

    pub(super) fn render_gap_statistics(
        &self,
        values: Option<(usize, crate::chart::gaps::GapStatistics)>,
    ) -> gpui::Div {
        let palette = design::Palette::for_theme(self.settings.dark);
        let group = values.map_or("", |(group, _)| ["A", "B", "C"][group.min(2)]);
        let count = values.map_or_else(|| "—".into(), |(_, stats)| stats.count.to_string());
        let mean = values
            .and_then(|(_, stats)| stats.mean_ms)
            .map_or_else(|| "—".into(), |mean| format!("{mean:.2} ms"));
        let mut panel = div().size_full().flex().flex_col().gap(px(12.0)).child(
            div()
                .h(px(22.0))
                .text_size(px(12.0))
                .text_color(rgb(palette.muted))
                .child(format!(
                    "{}  {group}",
                    self.text("当前窗口时间空隙", "Time gaps in view")
                )),
        );
        for (label, value) in [
            (self.text("空隙数量", "Gap count"), count),
            (self.text("平均间隔", "Mean interval"), mean),
        ] {
            panel = panel.child(
                div()
                    .h(px(22.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(design::DISPLAY_FONT)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(value),
                    ),
            );
        }
        panel
    }

    fn select_statistics_group(&mut self, key: u32, cx: &mut Context<Self>) {
        let Some(index) = self.workspace.analysis.as_ref().and_then(|analysis| {
            analysis.input.datasets.iter().position(|(candidate, _)| *candidate == key)
        }) else { return };
        if self.workspace.export_group != index {
            self.workspace.export_group = index;
            cx.notify();
        }
    }

    pub(super) fn detail_statistics(&self, metric: usize, palette: design::Palette, cx: &mut Context<Self>) -> gpui::Div {
        let group = self.workspace.export_group;
        let result = self
            .analysis_chart()
            .and_then(|chart| chart.borrow().presented_result());
        let dataset = result
            .as_ref()
            .filter(|result| self.detail_statistics_current(result, metric))
            .and_then(|result| result.datasets.get(group));
        let summary = dataset.and_then(|dataset| dataset.statistics.as_deref());
        let histogram = self.workspace.model.active().spec.histogram;
        #[cfg(feature = "ui-restoration-probe")]
        self.workspace.histogram_statistics_shown.set(summary.filter(|_| histogram).map(|s| (group, s.sample_count)));
        let groups = self.workspace.analysis.as_ref().map(|analysis| &analysis.input.datasets);
        let names = ["A", "B", "C"];
        let heading = if let Some(groups) = groups.filter(|groups| histogram && groups.len() > 1) {
            let mut buttons = div().flex().items_center().gap(px(2.0));
            for (index, ((key, _), label)) in groups.iter().zip(names).enumerate() {
                let key = *key;
                let button = workspace::view_preset_button(
                    format!("histogram-dataset-{index}"), label, palette, index == group, true,
                )
                .w(px(26.0)).h(px(26.0)).px(px(0.0)).rounded(px(5.0))
                .on_click(cx.listener(move |host, _, _, cx| host.select_statistics_group(key, cx)));
                #[cfg(feature = "ui-restoration-probe")]
                let button = button.relative().child(probe::control_bounds(
                    self.workspace.histogram_dataset_controls[index].clone(),
                ));
                buttons = buttons.child(button);
            }
            div().flex().items_center().justify_between().gap(px(6.0))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.text("统计与导出", "Statistics & export")))
                .child(buttons)
        } else {
            div().font_weight(gpui::FontWeight::SEMIBOLD)
                .child(format!("{}  {}", self.text("统计", "Statistics"), names[group.min(2)]))
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(if histogram { 7.0 } else { 12.0 }))
            .child(heading)
            .child(
                div()
                    .h(px(22.0))
                    .text_size(px(12.0))
                    .text_color(rgb(palette.muted))
                    .child(if self.workspace.analysis.is_none() {
                        self.text("暂停后查看完整统计", "Pause to view full statistics")
                    } else if dataset.is_none() || summary.is_none() {
                        self.text("正在计算…", "Calculating…")
                    } else if summary.is_none_or(|summary| summary.sample_count == 0) {
                        self.text("此范围暂无有效样本", "No valid samples in this range")
                    } else if self
                        .workspace
                        .analysis
                        .as_ref()
                        .is_some_and(|a| a.range.is_some())
                    {
                        self.text("所选时间范围", "Selected time range")
                    } else {
                        self.text("全部采集数据", "Full capture")
                    }),
            );
        let (Some(result), Some(dataset), Some(summary)) = (result.as_deref(), dataset, summary) else {
            return panel;
        };
        let parameters = &result.request.parameters;
        for (label, number) in statistics::rows(summary, dataset, result, self.settings.english) {
            panel = panel.child(
                div()
                    .min_h(px(22.0))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_x(px(8.0))
                    .gap_y(px(2.0))
                    .child(div().text_color(rgb(palette.muted)).child(label))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(design::DISPLAY_FONT)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(number),
                    ),
            );
        }
        if let Some(counts) = summary.displacement_directions {
            panel = panel.child(statistics::direction_shares(
                counts, summary.sample_count, self.settings.english, palette,
            ));
        }
        if let Some(explanation) = statistics::explanation(
            parameters.metric,
            parameters.histogram.is_some(),
            self.settings.english,
        ) {
            panel = panel.child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(rgb(palette.muted))
                    .child(explanation),
            );
        }
        panel
    }

    pub(super) fn analysis_header(
        &self,
        metric: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .min_h(px(44.0))
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.0))
            .gap_y(px(4.0))
            .child(
                self.analysis_legend(metric, cx)
                    .max_w_full()
                    .min_w_0(),
            )
            .child(self.report_mark_strip(window, cx))
            .child(self.report_mark_controls(cx))
            .when(
                self.workspace.model.mode
                    == crate::product::performance_layout::ChartLayoutMode::Trajectory
                    && self.workspace_summary_groups() > 1,
                |header| header.child(self.workspace_summary_readout()),
            )
    }

    fn analysis_legend(&self, metric: usize, cx: &mut Context<Self>) -> gpui::Div {
        let palette = design::Palette::for_theme(self.settings.dark);
        let prefix = self
            .workspace
            .analysis
            .as_ref()
            .map(|analysis| &analysis.input)
            .or(self.workspace.latest.as_ref())
            .filter(|prefix| !prefix.datasets.is_empty());
        let datasets: Vec<_> = if let Some(prefix) = prefix {
            prefix
                .datasets
                .iter()
                .map(|(key, snapshot)| (*key, snapshot.metadata().display_name.clone()))
                .collect()
        } else {
            let runtime = self.runtime.borrow();
            self.selected
                .iter()
                .map(|key| {
                    (
                        *key,
                        runtime.device_catalog.label(*key).unwrap_or("—").to_owned(),
                    )
                })
                .collect()
        };
        let visible_count = datasets
            .iter()
            .filter(|(key, _)| !self.workspace.hidden_datasets.contains(key))
            .count();
        let can_inspect = self.workspace.analysis.is_some()
            && !self.lock.locked()
            && self.runtime.borrow().pending_action().is_none();
        let axes =
            crate::product::secondary_metric(metric, self.workspace.model.active().spec.histogram)
                .map(crate::product::axis_symbols);
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(16.0))
            .gap_y(px(4.0))
            .text_size(px(13.0));
        for (side, (key, name)) in datasets.iter().enumerate() {
            let key = *key;
            let visible = !self.workspace.hidden_datasets.contains(&key);
            let can_toggle = can_inspect && (!visible || visible_count > 1);
            let color = crate::chart_view::dataset_color(self.settings.dark, side);
            row = row.child(
                div()
                    .id(("analysis-legend", key))
                    .max_w_full()
                    .flex_shrink_0()
                    .min_h(px(30.0))
                    .rounded(design::radius(design::RADIUS_COMPACT))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(can_toggle, |item| {
                        item.cursor_pointer()
                            .focusable()
                            .hover(move |style| style.bg(rgb(palette.hover)))
                            .active(move |style| style.bg(rgb(palette.control_selected)))
                            .focus_visible(move |style| style.bg(rgb(palette.control_selected)))
                    })
                    .on_click(cx.listener(move |host, _, _, cx| {
                        if can_toggle {
                            host.toggle_analysis_dataset(key);
                            cx.notify();
                        }
                    }))
                    .when(axes.is_none(), |item| {
                        item.child(div().w(px(14.0)).h(px(2.0)).flex_shrink_0().bg(rgb(color)))
                    })
                    .when_some(axes, |item, [x, y]| {
                        item.child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(8.0))
                                .child(workspace::legend(x, color, palette).flex_shrink_0())
                                .child(
                                    workspace::legend(
                                        y,
                                        [0x55adcf, 0xe6b850, 0x9abbae][side.min(2)],
                                        palette,
                                    )
                                    .flex_shrink_0(),
                                ),
                        )
                    })
                    .child(["A", "B", "C"][side.min(2)])
                    .when(!name.is_empty(), |item| {
                        item.child(div().min_w_0().child(name.clone()))
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .text_color(rgb(palette.muted))
                            .child(format!(
                                "{} DPI",
                                self.performance_cpi(key, side)
                                    .map_or_else(|| "—".into(), |value| format!("{value:.0}"))
                            )),
                    )
                    .when(datasets.len() > 1, |item| {
                        item.child(
                            workspace::toggle_indicator(visible, palette)
                                .when(!can_toggle, |switch| switch.opacity(0.4)),
                        )
                    })
                    .when(!visible, |item| item.text_color(rgb(palette.muted))),
            );
        }
        row
    }

    pub(super) fn pane_histogram_spec(
        &self,
        pane: workspace::model::PaneDescriptor,
    ) -> clicksync_chart::HistogramSpec {
        self.workspace
            .histogram_specs
            .get(&(pane.id, pane.spec.metric))
            .copied()
            .unwrap_or_else(|| clicksync_chart::HistogramSpec {
                policy: clicksync_chart::HistogramPolicy::Adaptive,
                scale: self.settings.performance_plot_preferences
                    .histogram_scale(pane.id.plot_preference_pane(), pane.spec)
                    .unwrap_or_default()
                    .chart_scale(),
            })
    }

    fn presented_histogram_layout(&self, metric: usize) -> Option<clicksync_chart::HistogramLayout> {
        let result = self.analysis_chart()?.borrow().presented_result()?;
        if result.request.kind != clicksync_chart::gpu::PlotKind::Histogram
            || !self.detail_statistics_current(&result, metric)
        {
            return None;
        }
        result.datasets.iter().find_map(|dataset| dataset.histogram_layout)
    }

    pub(super) fn toggle_histogram_policy(&mut self, metric: usize) {
        let pane = self.workspace.model.active();
        if !pane.spec.histogram || pane.spec.metric != metric {
            return;
        }
        let mut spec = self.pane_histogram_spec(pane);
        spec.policy = if matches!(spec.policy, clicksync_chart::HistogramPolicy::Fixed(_)) {
            clicksync_chart::HistogramPolicy::Adaptive
        } else if let Some(layout) = self.presented_histogram_layout(metric) {
            clicksync_chart::HistogramPolicy::Fixed(layout)
        } else {
            return;
        };
        self.workspace.histogram_specs.insert((pane.id, metric), spec);
        // A pinned bar can rebind by its exact edges when the new result is presented.
        if !self.workspace.inspection.is_locked() {
            self.clear_analysis_hover();
        }
        self.clear_analysis_query();
    }

    pub(super) fn toggle_detail_option(&mut self, metric: usize, id: usize) {
        let pane = self.workspace.model.active();
        let mut options = self.detail_options(metric);
        match id {
            0 => options.toggle_lines(),
            1 => options.stems = !options.stems,
            2 => options.toggle_trend(),
            _ => options.gaps = !options.gaps,
        }
        self.set_pane_layers(pane, options, id < 3);
    }

    pub(super) fn toggle_pane_gaps(&mut self, pane: workspace::model::PaneDescriptor) {
        let mut options = self.pane_options(pane);
        options.gaps = !options.gaps;
        self.set_pane_layers(pane, options, false);
    }

    fn set_pane_layers(&mut self, pane: workspace::model::PaneDescriptor, options: PlotOptions, save_to_disk: bool) {
        self.workspace
            .detail_options
            .insert((pane.id, pane.spec), options);
        self.settings
            .performance_plot_preferences
            .set_plot_options(pane.id.plot_preference_pane(), pane.spec, options);
        if save_to_disk {
            self.save_settings();
        }
        // Request comparison will invalidate only this metric, not the other view slots.
        self.changed_analysis_layers();
    }

    pub(super) fn analysis_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
        let palette = design::Palette::for_theme(self.settings.dark);
        let menu_pane = self.workspace.plot_menu;
        let current = self
            .workspace
            .model
            .visible()
            .find(|pane| Some(pane.id) == menu_pane)
            .unwrap_or_else(|| self.workspace.model.active())
            .spec;
        let mut items = div().flex().flex_col().gap(px(12.0));
        for (zh, en, metrics, histogram) in [
            (
                "采样与位移",
                "Timing & displacement",
                &[11, 5, 8, 0, 1, 17, 9, 10, 18][..],
                false,
            ),
            ("分布", "Distribution", &[5, 0, 1, 2][..], true),
            ("速度", "Speed", &[16, 13, 14, 19][..], false),
            (
                "其他指标",
                "Other metrics",
                &[6, 7, 3, 4, 2, 12, 15][..],
                false,
            ),
        ] {
            let mut choices = div().flex().flex_wrap().gap(px(4.0));
            for &metric in metrics {
                let (_, chinese, english) = METRICS[metric];
                let selected = current.metric == metric && current.histogram == histogram;
                choices = choices.child(
                    menu_item(
                        format!(
                            "{}-{metric}",
                            if histogram {
                                "detail-histogram"
                            } else if [6, 7, 3, 4, 2, 12, 15].contains(&metric) {
                                "detail-extra"
                            } else {
                                "detail-type"
                            }
                        ),
                        self.text(chinese, english),
                        palette,
                        selected,
                        true,
                    )
                    .w(px(154.0))
                    .on_click(cx.listener(move |host, _, _, cx| {
                        if let Some(origin) = menu_pane {
                            host.select_pane_plot(
                                origin,
                                crate::product::performance_layout::PlotSpec { metric, histogram },
                            );
                        } else {
                            host.open_plot_detail(metric, histogram);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    })),
                );
            }
            items = items.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .px(px(10.0))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(palette.muted))
                            .child(self.text(zh, en)),
                    )
                    .child(choices),
            );
        }
        let menu = div()
            .rounded(design::radius(design::RADIUS_SURFACE))
            .shadow_md()
            .w(px(340.0))
            .max_h(px(640.0))
            .id("detail-types")
            .overflow_y_scroll()
            .occlude()
            .p(px(8.0))
            .bg(rgb(palette.panel))
            .border_1()
            .border_color(rgb(palette.hairline))
            .on_mouse_down_out(cx.listener(|host, _, _, cx| {
                host.workspace.detail_menu = false;
                host.workspace.plot_menu = None;
                cx.notify();
            }))
            .child(items);
        div()
            .absolute()
            .top(px(if menu_pane.is_some() { 34.0 } else { 42.0 }))
            .when(menu_pane.is_some(), |row| row.right_0())
            .when(menu_pane.is_none(), |row| row.left_0())
            .child(
                gpui::anchored()
                    .anchor(if menu_pane.is_some() {
                        gpui::Corner::TopRight
                    } else {
                        gpui::Corner::TopLeft
                    })
                    .snap_to_window_with_margin(px(8.0))
                    .child(menu),
            )
    }

    pub(super) fn analysis_data_menu(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let palette = design::Palette::for_theme(self.settings.dark);
        let mut items = div().flex().flex_col().gap(px(4.0));
        if self.file_busy && self.workspace.file_context.as_ref().is_some_and(|context| {
            matches!(context.destination, Destination::Primary | Destination::Comparison)
        }) {
            let progress = self.runtime.borrow().files.progress();
            let (read, total) = progress.bytes();
            let label = if total == 0 {
                self.text("准备导入…", "Preparing import…").to_owned()
            } else {
                format!("{} {:.1} / {:.1} MiB", self.text("导入读取", "Import read"),
                    read as f64 / 1048576.0, total as f64 / 1048576.0)
            };
            items = items.child(div().px(px(12.0)).py(px(6.0)).child(label))
                .child(menu_item("cancel-import", self.text("取消导入", "Cancel import"), palette, false, true)
                    .on_click(move |_, _, _| progress.cancel()));
        }
        for (action, chinese, english) in [
            ("import", "导入数据 JSON…", "Import data JSON…"),
            ("compare", "导入比较数据 JSON…", "Import comparison JSON…"),
            ("export", "导出完整数据 JSON…", "Export full data JSON…"),
        ] {
            if self.workspace.model.is_detail() && action == "import" {
                continue;
            }
            let enabled = !self.file_busy
                && (action != "export"
                    || self.workspace.analysis.as_ref().is_some_and(|analysis| {
                        analysis
                            .input
                            .datasets
                            .get(self.workspace.export_group)
                            .is_some_and(|(_, snapshot)| snapshot.event_count() > 0)
                    }))
                && (action != "compare" || self.workspace.analysis.is_some());
            items = items.child(
                menu_item(
                    format!("dataset-{action}"),
                    self.text(chinese, english),
                    palette,
                    false,
                    enabled,
                )
                .on_click(cx.listener(move |host, _, _, cx| {
                    if enabled {
                        host.prompt_analysis_file(action, cx);
                    }
                    cx.notify();
                })),
            );
        }
        if self.workspace.analysis.is_some() {
            items = items.child(div().px(px(12.0)).py(px(6.0)).text_size(px(12.0))
                .text_color(rgb(palette.muted))
                .child(self.text("导出所选数据组的全部记录，不受时间范围限制。",
                    "Exports all records of the selected dataset, independent of the time range.")));
        }
        if let Some(analysis) = &self.workspace.analysis {
            items = items.child(
                div()
                    .mt(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(rgb(palette.hairline))
                    .text_size(px(12.0))
                    .text_color(rgb(palette.muted))
                    .child(self.text("统计与导出使用的数据组", "Dataset for statistics & export")),
            );
            for (index, (key, snapshot)) in analysis.input.datasets.iter().enumerate() {
                let cpi = self
                    .performance_cpi(*key, index)
                    .map_or_else(|| "—".into(), |value| format!("{value:.0}"));
                let name = format!(
                    "{} · {} · {cpi} DPI",
                    ["A", "B", "C"][index.min(2)],
                    snapshot.metadata().display_name
                );
                let removable = self.workspace.groups.iter().any(|group| group.key == *key);
                let key = *key;
                items = items.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(4.0))
                        .child(
                            menu_item(
                                format!("dataset-select-{index}"),
                                name,
                                palette,
                                self.workspace.export_group == index,
                                true,
                            )
                            .flex_1()
                            .min_w_0()
                            .h_auto()
                            .min_h(px(40.0))
                            .py(px(8.0))
                            .on_click(cx.listener(
                                move |host, _, _, cx| {
                                    host.select_statistics_group(key, cx);
                                },
                            )),
                        )
                        .when(removable, |row| {
                            row.child(
                                menu_item(
                                    format!("dataset-remove-{key}"),
                                    self.text("移除", "Remove"),
                                    palette,
                                    false,
                                    !self.file_busy,
                                )
                                .on_click(cx.listener(
                                    move |host, _, _, cx| {
                                        if !host.file_busy {
                                            host.remove_comparison_group(key);
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                );
            }
        }
        if self.workspace.staged_group.is_some() {
            items = items
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(6.0))
                        .text_size(px(12.0))
                        .child(self.text(
                            "比较组已满。替换最早导入的一组？",
                            "Comparison slots are full. Replace the oldest import?",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(
                            compact_button(
                                "comparison-replace",
                                self.text("替换", "Replace"),
                                palette,
                                true,
                                true,
                            )
                            .on_click(cx.listener(|host, _, _, cx| {
                                host.finish_comparison_replace(true);
                                cx.notify();
                            })),
                        )
                        .child(
                            menu_item(
                                "comparison-cancel",
                                self.text("取消", "Cancel"),
                                palette,
                                false,
                                true,
                            )
                            .on_click(cx.listener(|host, _, _, cx| {
                                host.finish_comparison_replace(false);
                                cx.notify();
                            })),
                        ),
                );
        }
        div()
            .id("analysis-data-menu")
            .absolute()
            .top(px(42.0))
            .left_0()
            .rounded(design::radius(design::RADIUS_SURFACE))
            .shadow_md()
            .w(px(372.0))
            .max_h(px(580.0))
            .overflow_y_scroll()
            .p(px(8.0))
            .bg(rgb(palette.panel))
            .border_1()
            .border_color(rgb(palette.hairline))
            .occlude()
            .on_mouse_down_out(cx.listener(|host, _, _, cx| {
                host.workspace.data_menu = false;
                cx.notify();
            }))
            .child(items)
    }

    fn analysis_file_error(&mut self, error: String) {
        if self.workspace.chart_window {
            self.control_error = Some(error);
        } else {
            self.file_message = Some(format!(
                "{}{error}",
                self.text("导入失败：", "Import failed: ")
            ));
        }
    }

    pub(super) fn submit_analysis_file(
        &mut self,
        request: FileRequest,
        destination: Destination,
        presented: Option<u64>,
    ) {
        let operation = match &request {
            FileRequest::ImportAnalysis { operation, .. }
            | FileRequest::ConvertRange { operation, .. } => *operation,
            _ => self.next_request,
        };
        self.next_request += 1;
        let submitted = self
            .runtime
            .borrow_mut()
            .submit_file(self.receiver, request);
        match submitted {
            Ok(()) => {
                self.file_busy = true;
                self.workspace.file_context = Some(FileContext {
                    operation,
                    epoch: self.workspace.file_epoch,
                    source: self.import_identity,
                    request: presented,
                    pane: self.workspace.model.active(),
                    destination,
                });
            }
            Err(error) => self.analysis_file_error(error),
        }
    }

    pub(super) fn prompt_analysis_file(&mut self, action: &'static str, cx: &mut Context<Self>) {
        if self.file_busy
            || self.lock.locked()
            || self.runtime.borrow().pending_action().is_some()
            || (action == "import" && self.workspace.chart_window && self.workspace.model.is_detail())
            || (action == "compare" && self.workspace.analysis.is_none())
            || !matches!(action, "import" | "compare" | "export")
        {
            return;
        }
        self.workspace.data_menu = false;
        self.file_message = None;
        let operation = self.next_request;
        let epoch = self.workspace.file_epoch;
        let source = self.import_identity;
        if matches!(action, "import" | "compare") {
            let budget = self
                .runtime
                .borrow()
                .backend
                .as_ref()
                .map(|backend| backend.byte_budget())
                .unwrap_or_else(|| {
                    clicksync_core::SharedByteBudget::new(
                        clicksync_core::SessionConfig::default().managed_memory_budget_bytes,
                    )
                });
            let existing = if action == "compare" {
                self.workspace
                    .analysis
                    .as_ref()
                    .map_or_else(Vec::new, |analysis| {
                        analysis
                            .input
                            .datasets
                            .iter()
                            .enumerate()
                            .map(|(side, (key, snapshot))| {
                                (snapshot.clone(), self.performance_cpi(*key, side))
                            })
                            .collect()
                    })
            } else {
                Vec::new()
            };
            let destination = if action == "import" {
                Destination::Primary
            } else {
                Destination::Comparison
            };
            let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("ClickSync JSON".into()),
            });
            self.file_busy = true;
            cx.spawn(async move |host, cx| {
                let answer = chosen.await;
                let _ = host.update(cx, |host, cx| {
                    host.file_busy = false;
                    cx.notify();
                    if host.workspace.file_epoch != epoch || host.import_identity != source {
                        return;
                    }
                    match answer {
                        Ok(Ok(Some(paths))) if !paths.is_empty() => host.submit_analysis_file(
                            FileRequest::ImportAnalysis {
                                path: paths[0].clone(),
                                operation,
                                budget: budget.clone(),
                                existing: existing.clone(),
                            },
                            destination,
                            None,
                        ),
                        Ok(Err(error)) => host.analysis_file_error(error.to_string()),
                        _ => {}
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let Some(analysis) = &self.workspace.analysis else {
            return;
        };
        let Some((key, snapshot)) = analysis.input.datasets.get(self.workspace.export_group) else {
            return;
        };
        // Export the selected fixed input, never a viewport or filtered chart payload.
        let snapshot = snapshot.clone();
        let cpi = self.performance_cpi(*key, self.workspace.export_group);
        let directory = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
        let filename = default_export_filename(&snapshot.metadata().display_name);
        let chosen = cx.prompt_for_new_path(&directory, Some(&filename));
        self.file_busy = true;
        cx.spawn(async move |host, cx| {
            let answer = chosen.await;
            let _ = host.update(cx, |host, cx| {
                host.file_busy = false;
                match answer {
                    Ok(Ok(Some(path))) => {
                        host.submit_analysis_file(
                            FileRequest::Export {
                                path,
                                snapshot: snapshot.clone(),
                                cpi,
                            },
                            Destination::Output,
                            None,
                        );
                        if let Some(context) = &mut host.workspace.file_context {
                            context.epoch = epoch;
                            context.source = source;
                        }
                    }
                    Ok(Err(error))
                        if host.workspace.file_epoch == epoch && host.import_identity == source =>
                    {
                        host.control_error = Some(error.to_string())
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn take_analysis_file_result(
        &mut self,
        result: &Result<FileResult, String>,
    ) -> bool {
        let Some(context) = self.workspace.file_context.take() else {
            return false;
        };
        if context.epoch != self.workspace.file_epoch || context.source != self.import_identity {
            return true;
        }
        if context.destination == Destination::Query
            && (self.workspace.model.pane(context.pane.slot) != Some(context.pane)
                || context
                    .request
                    .is_none_or(|request| !self.analysis_request_is_current(request)))
        {
            self.query_request = None;
            return true;
        }
        match result {
            Ok(FileResult::ImportedAnalysis { group, operation })
                if *operation == context.operation =>
            {
                if context.destination == Destination::Primary {
                    self.workspace.clear_report_marks();
                    self.imported = Some((group.snapshot.clone(), group.cpi));
                    self.workspace.export_group = 0;
                    self.workspace.groups.clear();
                    self.workspace.staged_group = None;
                    self.comparison = None;
                    self.workspace.analysis = None;
                    self.adopt_analysis_input();
                    if !self.workspace.chart_window {
                        self.workspace.model.home();
                        self.workspace.setup_requests.open_after_import = true;
                    }
                } else {
                    self.add_comparison_group(group.clone());
                }
            }
            Ok(FileResult::Query(query)) => {
                if context.request == Some(query.request_id)
                    && self.analysis_request_is_current(query.request_id)
                {
                    self.query = Some(query.clone());
                }
                self.query_request = None;
            }
            Ok(FileResult::Saved(path)) => {
                self.file_message = Some(format!(
                    "{} · {}",
                    self.text("已导出", "Exported"),
                    path.display()
                ))
            }
            Ok(FileResult::Duplicate { operation }) if *operation == context.operation => {
                self.file_message = Some(
                    self.text("该数据组已存在。", "This dataset is already present.")
                        .into(),
                );
            }
            Ok(FileResult::ConvertedRange { operation, range })
                if *operation == context.operation =>
            {
                if let Some((start, end)) = range {
                    self.apply_analysis_basis(Some((*start, *end)));
                } else {
                    self.workspace.range_error = Some(self.text(
                        "这个范围在另一时间基准中无法保持同一组报告。请清除范围后切换。",
                        "This range cannot keep the same reports in the other time basis. Clear the range first.").into());
                }
            }
            Err(error) => self.analysis_file_error(error.clone()),
            _ => {}
        }
        true
    }

    fn adopt_analysis_input(&mut self) {
        let fixed = self
            .workspace
            .analysis
            .as_ref()
            .map(|analysis| (analysis.input.clone(), analysis.range));
        self.save_detail_view();
        self.retire_plot_views();
        self.workspace.analysis = None;
        self.workspace.file_epoch += 1;
        self.import_identity += 1;
        self.workspace.detail_viewports.clear();
        self.workspace.link = None;
        self.workspace.overview_viewports.clear();
        self.workspace.selected_point = None;
        self.workspace.hidden_datasets.retain(|key| {
            self.workspace.groups.iter().any(|group| group.key == *key)
                || self.selected.contains(key)
        });
        self.query = None;
        if let Some((input, range)) = fixed {
            let mut datasets = if let Some((snapshot, _)) = &self.imported {
                vec![(u32::MAX - 1, snapshot.clone())]
            } else {
                input
                    .datasets
                    .iter()
                    .filter(|(key, _)| self.selected.contains(key))
                    .cloned()
                    .collect()
            };
            datasets.extend(
                self.workspace
                    .groups
                    .iter()
                    .map(|group| (group.key, group.snapshot.clone())),
            );
            self.workspace.analysis = Some(workspace::AnalysisContext {
                input: Arc::new(crate::backend::SessionPrefix {
                    datasets,
                    ..(*input).clone()
                }),
                range,
            });
        }
        let selected = &self.selected;
        let imported = self.imported.is_some();
        let groups = &self.workspace.groups;
        self.workspace.marks.retain_datasets(|key| {
            (if imported { key == u32::MAX - 1 } else { selected.contains(&key) })
                || groups.iter().any(|group| group.key == key)
        });
    }

    fn analysis_request_is_current(&self, request: u64) -> bool {
        self.plot_views().iter().any(|chart| {
            chart.borrow().presented_result().is_some_and(|result| {
                result.request.id == request
                    && self
                        .workspace
                        .panes
                        .iter()
                        .filter_map(|pane| pane.target.as_ref())
                        .any(|target| result.eligible_for(target))
            })
        })
    }

    pub(super) fn toggle_analysis_basis(&mut self) {
        if self.workspace.analysis.is_none() || self.lock.locked() {
            return;
        }
        if self.file_busy {
            return;
        }
        if let Some(analysis) = &self.workspace.analysis
            && let Some(range) = analysis.range
        {
            let snapshots = analysis
                .input
                .datasets
                .iter()
                .map(|(_, snapshot)| snapshot.clone())
                .collect();
            self.submit_analysis_file(
                FileRequest::ConvertRange {
                    snapshots,
                    range,
                    logical: self.logical,
                    operation: self.next_request,
                },
                Destination::Basis,
                None,
            );
        } else {
            self.apply_analysis_basis(None);
        }
    }

    fn apply_analysis_basis(&mut self, range: Option<(f64, f64)>) {
        self.save_detail_view();
        self.logical = !self.logical;
        if let Some(analysis) = &mut self.workspace.analysis {
            analysis.range = range;
        }
        self.settings.performance_logical = self.logical;
        self.save_settings();
        self.workspace.range_error = None;
        // Keep the complete chart and its presentation until the replacement
        // is ready; a basis change is not a new or empty recording.
        self.cancel_analysis_pointer();
        self.invalidate_analysis();
    }

    pub(super) fn add_comparison_group(&mut self, mut group: Group) {
        // The FileWorker checks full input equality before this UI handoff.
        let limit = if self.workspace.dual && self.imported.is_none() {
            1
        } else {
            2
        };
        if self.workspace.groups.len() == limit {
            self.workspace.staged_group = Some(group);
            self.workspace.data_menu = true;
            return;
        }
        self.workspace.next_group_key = self.workspace.next_group_key.max(1000) + 1;
        group.key = u32::MAX - self.workspace.next_group_key;
        self.workspace.groups.push(group);
        self.adopt_analysis_input();
    }

    pub(super) fn finish_comparison_replace(&mut self, replace: bool) {
        if let Some(group) = self.workspace.staged_group.take()
            && replace
        {
            if !self.workspace.groups.is_empty() {
                self.workspace.groups.remove(0);
            }
            self.add_comparison_group(group);
        }
    }

    pub(super) fn remove_comparison_group(&mut self, key: u32) {
        self.workspace.groups.retain(|group| group.key != key);
        self.workspace.export_group = 0;
        self.adopt_analysis_input();
    }

    pub(super) fn update_analysis_hover_for(&mut self, view: Rc<RefCell<ChartView>>) -> bool {
        if self.workspace.analysis.is_none() {
            return false;
        }
        let report = view
            .borrow()
            .hit()
            .map(|(result, key, index)| (result, key, index, None));
        let report = report.or_else(|| {
            view.borrow()
                .histogram_hit()
                .map(|(result, key, bin)| (result, key, bin.minimum.to_bits() as usize, Some(bin)))
        });
        let Some((result, key, index, bin)) = report else {
            let had_selection = self.workspace.selected_point.take().is_some();
            return self.clear_analysis_links() || had_selection;
        };
        let current = |result: &ChartResult| {
            matches!(
                result.request.prefix.phase,
                crate::backend::CapturePhase::Paused
                    | crate::backend::CapturePhase::Stopped
                    | crate::backend::CapturePhase::Faulted
            ) && self
                .workspace
                .panes
                .iter()
                .filter_map(|pane| pane.target.as_ref())
                .any(|target| result.eligible_for(target))
        };
        if !current(&result) {
            return false;
        }
        if bin.is_some() && result.stage != crate::chart::ChartStage::Complete { return false; }
        let selected = Some((result.request.id, key, index));
        let mut charts = Vec::new();
        let views = self.plot_views();
        for view in &views {
            if let Some(presented) = view.borrow().presented_result()
                && current(&presented)
                && charts
                    .iter()
                    .all(|chart: &Arc<ChartResult>| chart.request.id != presented.request.id)
            {
                charts.push(presented);
            }
        }
        let presentations = charts.iter().map(|chart| chart.publication_version()).collect::<Vec<_>>();
        if self.workspace.selected_point == selected
            && self.workspace.selected_stage == Some(result.stage)
            && self.workspace.selected_presentations == presentations
        {
            return false;
        }
        self.workspace.selected_point = selected;
        self.workspace.selected_stage = Some(result.stage);
        self.workspace.selected_presentations = presentations;
        for view in &views {
            view.borrow_mut().clear_link();
        }
        for other in &views {
            if !Rc::ptr_eq(other, &view) {
                other.borrow_mut().clear_hover();
            }
        }
        let answer = if result.stage == crate::chart::ChartStage::Complete {
            charts.retain(|chart| chart.stage == crate::chart::ChartStage::Complete);
            result.linked(key, index, &charts, bin)
        } else { result.linked_preview(key, index, &charts) };
        self.workspace.link = match answer {
            Ok(link) => {
                for view in &views {
                    let mut view = view.borrow_mut();
                    let key = view.dataset_key();
                    if let Some(request) = view.displayed_request_id()
                        && let Some(points) = link.marker_points(request, key)
                    {
                        let source_index = (key == link.key).then_some(link.index);
                        view.set_dataset_link(request, key, points.to_vec(), source_index);
                    }
                }
                // Only currently visible time panels participate in navigation.
                if !view.borrow().is_time_plot()
                    && let Some(target) = views
                        .iter()
                        .find(|target| target.borrow_mut().reveal_linked_time())
                {
                    self.sync_monitor_time(target);
                }
                Some(link)
            }
            Err(error) => {
                self.control_error = Some(error);
                None
            }
        };
        if result.request.kind == clicksync_chart::gpu::PlotKind::Trajectory
            && let Some(link) = &self.workspace.link
        {
            self.reveal_linked_monitor_values(link);
        } else {
            for view in &views {
                view.borrow_mut().clear_linked_value_reveal();
            }
        }
        true
    }

    fn clear_analysis_links(&mut self) -> bool {
        let mut changed = self.workspace.link.take().is_some();
        self.workspace.selected_stage = None;
        self.workspace.selected_presentations.clear();
        for view in self.plot_views() {
            let mut view = view.borrow_mut();
            view.clear_link();
            view.clear_hover();
            changed |= view.clear_linked_value_reveal();
        }
        changed
    }

    fn reveal_linked_monitor_values(&self, link: &crate::chart::LinkedResult) {
        use crate::product::performance_layout::PlotSpec;

        for pane in self.workspace.model.visible() {
            if pane.spec.histogram || pane.spec == PlotSpec::TRAJECTORY {
                continue;
            }
            let views = self.workspace_plot_views(pane.slot);
            let Some(primary) = views.first() else { continue };
            let points = views
                .iter()
                .find_map(|view| {
                    let view = view.borrow();
                    if view.dataset_key() != link.key || !view.is_time_plot() {
                        return None;
                    }
                    link.marker_points(view.displayed_request_id()?, link.key)
                })
                .filter(|points| !points.is_empty());
            // The primary draws the axes even when the inspected report belongs to an overlay.
            let mut primary = primary.borrow_mut();
            if let Some(points) = points {
                primary.reveal_linked_values(points);
            } else {
                primary.clear_linked_value_reveal();
            }
        }
    }

    pub(super) fn plot_views(&self) -> Vec<Rc<RefCell<ChartView>>> {
        self.workspace
            .model
            .visible()
            .flat_map(|pane| self.workspace_plot_views(pane.slot))
            .collect()
    }

    pub(super) fn all_plot_views(&self) -> Vec<Rc<RefCell<ChartView>>> {
        self.workspace
            .panes
            .iter()
            .flat_map(|pane| pane.views.iter().cloned())
            .collect()
    }

    pub(super) fn visible_views(
        &self,
        views: impl Iterator<Item = Rc<RefCell<ChartView>>>,
    ) -> Vec<Rc<RefCell<ChartView>>> {
        views
            .filter(|view| {
                !self
                    .workspace
                    .hidden_datasets
                    .contains(&view.borrow().dataset_key())
            })
            .collect()
    }

    pub(super) fn analysis_chart(&self) -> Option<Rc<RefCell<ChartView>>> {
        self.workspace_plot_views(self.workspace.model.active().slot)
            .into_iter()
            .next()
    }

    pub(super) fn toggle_analysis_dataset(&mut self, key: u32) {
        let Some(analysis) = &self.workspace.analysis else {
            return;
        };
        if self.workspace.hidden_datasets.remove(&key) {
            self.clear_analysis_interaction();
            return;
        }
        if analysis
            .input
            .datasets
            .iter()
            .filter(|(key, _)| !self.workspace.hidden_datasets.contains(key))
            .count()
            <= 1
        {
            return;
        }
        self.workspace.hidden_datasets.insert(key);
        let replacement = analysis
            .input
            .datasets
            .iter()
            .find(|(candidate, _)| !self.workspace.hidden_datasets.contains(candidate))
            .map(|(candidate, _)| *candidate);
        for options in self.workspace.detail_options.values_mut() {
            if options.gap_dataset == Some(key) {
                options.gap_dataset = replacement;
            }
        }
        for view in self.plot_views() {
            if view.borrow().dataset_key() == key {
                view.borrow_mut().close();
            }
        }
        self.clear_analysis_interaction();
    }
}

#[cfg(test)]
mod filename_tests {
    use super::default_export_filename;

    #[test]
    fn export_filename_uses_mouse_name_and_four_character_alphanumeric_code() {
        for name in ["罗技 G PRO X", "Razer_Viper_V3"] {
            let filename = default_export_filename(name);
            let stem = filename.strip_suffix(".json").unwrap();
            let (mouse_name, code) = stem.rsplit_once('_').unwrap();
            assert_eq!(mouse_name, name);
            assert_eq!(code.len(), 4);
            assert!(
                code.bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            );
            assert!(code.bytes().any(|byte| byte.is_ascii_uppercase()));
            assert!(code.bytes().any(|byte| byte.is_ascii_digit()));
        }
    }

    #[test]
    fn export_filename_sanitizes_invalid_characters_and_empty_names() {
        for (name, expected) in [
            (" .Mouse<>:\"/\\|?*\n. ", "Mouse__________"),
            ("", "Mouse"),
            (" . ", "Mouse"),
            (" \t. ", "_"),
            ("\r\n", "__"),
        ] {
            let filename = default_export_filename(name);
            let stem = filename.strip_suffix(".json").unwrap();
            let (mouse_name, _) = stem.rsplit_once('_').unwrap();
            assert_eq!(mouse_name, expected, "input: {name:?}");
        }
    }
}
