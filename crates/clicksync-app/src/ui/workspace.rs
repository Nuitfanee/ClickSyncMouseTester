use super::*;
use crate::backend::CapturePhase;
use crate::chart::{ChartRequest, ChartResult, ViewMode};
use crate::product::performance_analysis::{PlotOptions, PlotViewPreference};
use clicksync_chart::gpu::ResourceLimits;
mod gap_help;
mod interaction;
mod inspection;
mod layout;
mod marks;
#[cfg(feature = "ui-restoration-probe")]
pub(in crate::ui) use marks::MARK_ROW_HEIGHT;
pub(super) mod model;
use crate::product::performance_layout::{ChartLayoutMode, PlotSpec};
use model::{PaneDescriptor, PaneId, PaneState, WorkspaceModel};
#[cfg(feature = "ui-restoration-probe")]
pub(super) mod profile;

pub(super) use crate::product::{DEFAULT_MONITORS, MAX_MONITORS};

pub(super) fn apply_plot_preset(view: &mut ChartView, preset: PlotViewPreference) {
    match preset {
        PlotViewPreference::Global => view.fit_trajectory(),
        PlotViewPreference::Focus => view.fit_focus(),
    }
}

#[derive(Clone)]
pub(super) struct AnalysisContext {
    pub input: Arc<crate::backend::SessionPrefix>,
    pub range: Option<(f64, f64)>,
}

#[derive(Default)]
pub(super) struct Workspace {
    pub(super) pacing: crate::chart::pacing::PreviewPacing,
    pub(super) interaction: Option<interaction::Frame>,
    #[cfg(feature = "ui-restoration-probe")]
    pub capture_source: Option<clicksync_core::protocol::CaptureSource>,
    #[cfg(feature = "ui-restoration-probe")]
    pub preview_status: Option<crate::backend::AppStatus>,
    #[cfg(feature = "ui-restoration-probe")]
    pub capture_controls: [Rc<std::cell::Cell<Bounds<gpui::Pixels>>>; 3],
    #[cfg(feature = "ui-restoration-probe")]
    pub pane_title_controls: [Rc<std::cell::Cell<Bounds<gpui::Pixels>>>; 4],
    #[cfg(feature = "ui-restoration-probe")]
    pub gap_controls: [Rc<std::cell::Cell<Bounds<gpui::Pixels>>>; 4],
    #[cfg(feature = "ui-restoration-probe")]
    pub gap_help_controls: [Rc<std::cell::Cell<Bounds<gpui::Pixels>>>; 4],
    #[cfg(feature = "ui-restoration-probe")]
    pub gap_help_panel: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    #[cfg(feature = "ui-restoration-probe")]
    pub gap_dataset_control: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    #[cfg(feature = "ui-restoration-probe")]
    pub histogram_policy_control: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    #[cfg(feature = "ui-restoration-probe")]
    pub histogram_scale_controls: [Rc<std::cell::Cell<Bounds<gpui::Pixels>>>; 2],
    #[cfg(feature = "ui-restoration-probe")]
    pub histogram_dataset_controls: [Rc<std::cell::Cell<Bounds<gpui::Pixels>>>; 3],
    #[cfg(feature = "ui-restoration-probe")]
    pub histogram_statistics_shown: std::cell::Cell<Option<(usize, usize)>>,
    #[cfg(feature = "ui-restoration-probe")]
    pub recovery_control: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    #[cfg(feature = "ui-restoration-probe")]
    pub mark_controls: marks::MarkControls,
    #[cfg(feature = "ui-restoration-probe")]
    pub expected_panes: Option<probe::ExpectedWorkspace>,
    pub enabled: bool,
    pub chart_window: bool,
    pub child: Option<gpui::WindowHandle<GpuiHost>>,
    pub return_to: Option<(gpui::AnyWindowHandle, gpui::WeakEntity<GpuiHost>)>,
    pub setup_requests: performance_window::SetupRequests,
    pub opening: bool,
    pub closing: bool,
    pub model: WorkspaceModel,
    pub panes: [PaneState; crate::chart::trial::MAX_DEMANDS],
    pub layer_budget: clicksync_chart::gpu::LayerBudget,
    pub resource_topology: Option<(ChartLayoutMode, usize, usize)>,
    pub layer_quotas: [usize; crate::chart::trial::MAX_DEMANDS],
    pub scheduled: Option<crate::chart::trial::DemandSchedule>,
    pub analysis: Option<AnalysisContext>,
    pub latest: Option<Arc<crate::backend::SessionPrefix>>,
    pub summary: Option<Arc<crate::product::performance_summary::SummaryFrame>>,
    pub summary_target: Option<crate::product::performance_summary::SummaryRequest>,
    pub monitor_menu: bool,
    pub marks: marks::ReportMarks,
    pub mark_shortcut_width: Rc<std::cell::Cell<gpui::Pixels>>,
    pub mark_page: Rc<std::cell::Cell<Option<usize>>>,
    pub marks_menu: bool,
    pub gap_help: Option<PaneDescriptor>,
    pub mark_locate_failure: Option<usize>,
    pub device_side: usize,
    pub dual: bool,
    pub admission: Option<String>,
    pub suspended: bool,
    pub submitted: [u64; 4],
    pub completed: [u64; 4],
    pub motion: detail::PlotMotion,
    pub detail_menu: bool,
    pub data_menu: bool,
    pub histogram_specs: std::collections::HashMap<(PaneId, usize), clicksync_chart::HistogramSpec>,
    pub hidden_datasets: std::collections::HashSet<u32>,
    pub detail_options: std::collections::HashMap<
        (PaneId, PlotSpec),
        crate::product::performance_analysis::PlotOptions,
    >,
    pub detail_viewports:
        std::collections::HashMap<(PaneId, PlotSpec, bool), crate::chart_view::SavedViewport>,
    pub overview_viewports:
        std::collections::HashMap<(PaneId, PlotSpec, bool), crate::chart_view::SavedViewport>,
    pub detail_editors: Vec<gpui::Entity<editor::TextInput>>,
    pub detail_editor_context: Option<detail::RangeEditorContext>,
    pub range_error: Option<String>,
    pub groups: Vec<crate::product::performance_analysis::Group>,
    pub staged_group: Option<crate::product::performance_analysis::Group>,
    pub next_group_key: u32,
    pub export_group: usize,
    pub link: Option<crate::chart::LinkedResult>,
    pub(in crate::ui) inspection: inspection::Inspection,
    pub selected_point: Option<(u64, u32, usize)>,
    pub selected_stage: Option<crate::chart::ChartStage>,
    pub selected_presentations: Vec<(u64, u64, crate::chart::ChartStage)>,
    pub file_context: Option<detail::FileContext>,
    pub file_epoch: u64,
    pub plot_bounds: [Bounds<gpui::Pixels>; crate::chart::trial::MAX_DEMANDS],
    pub home_plot_bounds: [Bounds<gpui::Pixels>; crate::chart::trial::MAX_DEMANDS],
    pub capture_origin: Option<(PaneId, gpui::Point<gpui::Pixels>)>,
    pub plot_menu: Option<PaneId>,
    pub mode_menu: bool,
    pub split: layout::SplitState,
}

pub(super) fn limits(renderers: usize) -> ResourceLimits {
    let mut limits = ResourceLimits::default();
    let count = renderers.max(1);
    limits.readback_bytes = 0;
    // Exact live blocks are small; eight draws stretched one 100k trajectory
    // over dozens of display frames. CPU-time yielding bounds each tick too.
    limits.draws_per_tick = 256;
    limits.resident_bytes /= count;
    limits.resident_blocks /= count;
    // A daily Count/Interval scene has both raw and trend blocks. The former
    // 128-entry share evicted them with most of its byte budget still unused.
    // Bound metadata by the number of normal immutable blocks its existing
    // byte share can actually hold; do not enlarge the GPU byte budget.
    limits.resident_blocks = limits.resident_blocks.max(
        limits.resident_bytes
            / (crate::chart::GEOMETRY_BLOCK
                * std::mem::size_of::<clicksync_chart::gpu::Instance>()),
    );
    limits.instances_per_upload /= count;
    limits.layer_bytes /= count;
    limits.readback_bytes /= count;
    limits
}

pub(super) fn view_limits(slot: usize, devices: usize, monitors: usize) -> ResourceLimits {
    let devices = devices.max(1);
    let monitors = monitors.min(MAX_MONITORS);
    let mut budget = limits(devices * (1 + monitors));
    let total = ResourceLimits::default();
    let (weight, count) = if monitors == 0 {
        (100, devices)
    } else if slot == 0 {
        (72, devices)
    } else {
        (28, devices * monitors)
    };
    budget.layer_bytes = total.layer_bytes / 100 * weight / count;
    budget.readback_bytes = 0;
    budget
}

fn changed(target: Option<&ChartRequest>, request: &ChartRequest) -> bool {
    target.is_none_or(|old| {
        old.source_version != request.source_version
            || old.parameters != request.parameters
            || old.analysis != request.analysis
            || old.dataset_cpi != request.dataset_cpi
            || old.secondary_metric != request.secondary_metric
            || old.kind != request.kind
            || old.view != request.view
            || old.prefix.generation != request.prefix.generation
            || old.prefix.received_sequence != request.prefix.received_sequence
            || old.prefix.phase != request.prefix.phase
            || old.prefix.complete != request.prefix.complete
            || old.prefix.datasets.len() != request.prefix.datasets.len()
            || old
                .prefix
                .datasets
                .iter()
                .zip(&request.prefix.datasets)
                .any(|((old_key, old), (key, current))| {
                    old_key != key || old.session_revision() != current.session_revision()
                })
    })
}

impl Workspace {
    /// Retain measurement state, never entities or graphics owned by the closing window.
    pub fn for_window_handoff(&self) -> Self {
        Self {
            #[cfg(feature = "ui-restoration-probe")]
            expected_panes: self.expected_panes.clone(),
            enabled: self.enabled,
            dual: self.dual,
            analysis: self.analysis.clone(),
            latest: self.latest.clone(),
            model: self.model.clone(),
            layer_budget: self.layer_budget.clone(),
            marks: self.marks.clone(),
            histogram_specs: self.histogram_specs.clone(),
            hidden_datasets: self.hidden_datasets.clone(),
            detail_options: self.detail_options.clone(),
            detail_viewports: self.detail_viewports.clone(),
            overview_viewports: self.overview_viewports.clone(),
            groups: self.groups.clone(),
            staged_group: self.staged_group.clone(),
            next_group_key: self.next_group_key,
            export_group: self.export_group,
            file_epoch: self.file_epoch + 1,
            ..Default::default()
        }
    }

    pub fn retire(&mut self, runtime: &runtime::AppRuntime) {
        // The selection belongs to the input. A sibling pane's first frame can
        // arrive after the user picked a target in another pane of the same input.
        self.detail_options.clear();
        self.inspection = Default::default();
        self.marks.close_gap_layers();
        self.marks_menu = false;
        self.gap_help = None;
        self.mark_locate_failure = None;
        self.link = None;
        self.selected_point = None;
        self.interaction = Default::default();
        for slot in 0..4 {
            runtime.worker.remove_view(slot);
        }
        for pane in &mut self.panes {
            pane.retire();
        }
        self.resource_topology = None;
        self.layer_quotas = [0; crate::chart::trial::MAX_DEMANDS];
        self.split.cancel();
        self.analysis = None;
        self.latest = None;
        self.summary = None;
        self.summary_target = None;
    }

    pub fn resume(&mut self) {
        self.motion.cancel();
        self.analysis = None;
        self.marks.close_gap_layers();
        for pane in &mut self.panes {
            pane.target = None;
        }
        self.summary_target = None;
        self.model.home();
        self.detail_editor_context = None;
        self.detail_menu = false;
        self.gap_help = None;
        self.link = None;
        self.selected_point = None;
        self.detail_viewports.clear();
        self.overview_viewports.clear();
        self.file_epoch += 1;
    }
}

impl GpuiHost {
    pub(super) fn layout_configurable(&self) -> bool {
        let available = if self.page == Page::Performance && !self.workspace.chart_window {
            !self.performance_setup_blocked()
        } else {
            !self.lock.locked() && self.runtime.borrow().pending_action().is_none()
        };
        available
            && !self
                .workspace
                .latest
                .as_ref()
                .is_some_and(|prefix| prefix.phase == crate::backend::CapturePhase::Collecting)
    }

    pub(super) fn performance_devices_available(&self) -> bool {
        let required = if self.workspace.dual { 2 } else { 1 };
        self.selected.len() == required
            && self
                .runtime
                .borrow()
                .device_catalog
                .accepts_selection(&self.selected)
    }

    pub(super) fn performance_capture_status(&self) -> Option<crate::backend::AppStatus> {
        let status = self
            .runtime
            .borrow()
            .status()
            .filter(|status| status.generation >= self.page_generation);
        #[cfg(feature = "ui-restoration-probe")]
        let status = self.workspace.preview_status.clone().or(status);
        status
    }

    pub(super) fn can_start_from_canvas(&self) -> bool {
        self.workspace.analysis.is_none()
            && self.imported.is_none()
            && self.performance_devices_available()
            && !self.lock.locked()
            && !self.workspace.split.dragging()
            && self.runtime.borrow().accepts_receiver(self.receiver)
            && self.runtime.borrow().pending_action().is_none()
            && self.workspace.latest.as_ref().is_none_or(|prefix| {
                prefix.phase == crate::backend::CapturePhase::Empty
                    && prefix
                        .datasets
                        .iter()
                        .all(|(_, snapshot)| snapshot.event_count() == 0)
            })
    }

    pub(super) fn anchor_trajectory_capture(&mut self, generation: u64, resume: bool) {
        use clicksync_chart::{Coordinate, Point, gpu::Viewport};
        let clicked = self.workspace.capture_origin.take();
        for descriptor in self.workspace.model.roots() {
            if descriptor.spec != PlotSpec::TRAJECTORY {
                continue;
            }
            let slot = descriptor.slot;
            let saved = self.workspace.home_plot_bounds[slot];
            let bounds = if saved.size.width > px(0.0) {
                saved
            } else {
                self.workspace.plot_bounds[slot]
            };
            let position = clicked
                .filter(|(id, _)| *id == descriptor.id)
                .map_or(bounds.center(), |(_, position)| position);
            let width = f64::from(f32::from(bounds.size.width)).max(1.0);
            let height = f64::from(f32::from(bounds.size.height)).max(1.0);
            let mut anchor = Point {
                x: Coordinate::Scalar(0.0),
                y: Coordinate::Scalar(0.0),
            };
            let mut units_per_pixel = 1.0;
            if resume {
                if let Some(saved) = self.workspace.overview_viewports.get(&(
                    descriptor.id,
                    descriptor.spec,
                    self.logical,
                )) {
                    units_per_pixel = saved.viewport.width / width;
                } else if let Some(view) = self.workspace.panes[slot].views.first() {
                    units_per_pixel = view.borrow().viewport().width / width;
                }
                if let Some((_, snapshot)) = self
                    .workspace
                    .latest
                    .as_ref()
                    .and_then(|prefix| prefix.datasets.first())
                {
                    anchor = Point {
                        x: Coordinate::Integer(snapshot.summary_sum_x()),
                        y: Coordinate::Integer(snapshot.summary_sum_y()),
                    };
                }
            }
            let viewport = Viewport {
                origin: Point {
                    x: crate::chart_view::shift_view(
                        anchor.x,
                        -f64::from(f32::from(position.x - bounds.left())) * units_per_pixel,
                    ),
                    y: crate::chart_view::shift_view(
                        anchor.y,
                        -f64::from(f32::from(position.y - bounds.top())) * units_per_pixel,
                    ),
                },
                width: width * units_per_pixel,
                height: height * units_per_pixel,
            };
            self.workspace.panes[slot].capture_viewport = Some((generation, viewport));
        }
    }

    pub(super) fn start_from_canvas(
        &mut self,
        slot: usize,
        position: gpui::Point<gpui::Pixels>,
        window: &Window,
    ) {
        if !self.workspace.plot_bounds[slot].contains(&position) || !self.can_start_from_canvas() {
            return;
        }
        if !self.was_active && window.is_window_active() {
            self.activation_changed(window);
        }
        let Some(pane) = self.workspace.model.pane(slot) else {
            return;
        };
        self.workspace.capture_origin = Some((pane.id, position));
        self.capture_command("start");
        self.workspace.capture_origin = None;
    }

    pub(super) fn performance_cpi(&self, key: u32, side: usize) -> Option<f64> {
        if let Some(group) = self.workspace.groups.iter().find(|group| group.key == key) {
            group.cpi
        } else if key == u32::MAX {
            self.comparison.as_ref().and_then(|(_, cpi)| *cpi)
        } else if let Some((_, cpi)) = &self.imported {
            *cpi
        } else {
            Some(if side == 0 {
                self.settings.cpi
            } else {
                self.settings.performance_b_cpi
            } as f64)
        }
    }

    pub(super) fn toggle_monitor(&mut self, metric: usize) {
        // Save against the old slot-to-metric mapping, before removing an entry.
        if self.workspace.analysis.is_some() {
            self.save_detail_view();
        }
        if let Some(index) = self
            .settings
            .monitor_metrics
            .iter()
            .position(|id| *id == metric)
        {
            self.settings.monitor_metrics.remove(index);
        } else if self.settings.monitor_metrics.len() < MAX_MONITORS {
            self.settings.monitor_metrics.push(metric);
        } else {
            self.workspace.admission = Some(
                self.text(
                    "当前窗口与共享图形预算最多同时监看三图。请先移除一图。",
                    "The window and shared graphics budget admit three monitors. Remove one first.",
                )
                .into(),
            );
            return;
        }
        self.workspace.admission = None;
        self.reconfigure_workspace();
        self.save_settings();
    }

    pub(super) fn reconfigure_workspace(&mut self) {
        self.save_detail_view();
        let next = WorkspaceModel::new(
            &self.settings.performance_layout,
            &self.settings.monitor_metrics,
        );
        for slot in 0..crate::chart::trial::MAX_DEMANDS {
            if self.workspace.model.root(slot) != next.root(slot) {
                self.runtime.borrow().worker.remove_view(slot);
                self.workspace.panes[slot].retire();
                self.workspace.panes[slot].capture_viewport = None;
            }
        }
        self.workspace.model = next;
        self.sync_trajectory_gap_marks();
        self.workspace.scheduled = None;
        self.workspace.plot_menu = None;
        self.workspace.gap_help = None;
        self.workspace.mode_menu = false;
        self.cancel_split_preview();
        self.clear_analysis_interaction();
        self.configure_workspace_resources();
    }

    pub(super) fn set_chart_mode(&mut self, mode: ChartLayoutMode) {
        if !self.layout_configurable() {
            return;
        }
        if self.workspace.chart_window && self.workspace.model.is_detail() {
            if mode == ChartLayoutMode::Single {
                return;
            }
            if self.workspace.model.mode == mode {
                self.show_plot_overview();
                return;
            }
        }
        if self.settings.performance_layout.mode == mode {
            return;
        }
        self.save_detail_view();
        self.settings.performance_layout.mode = mode;
        self.reconfigure_workspace();
        self.save_settings();
    }

    fn sync_chart_schedule(&mut self, suspended: bool) {
        let schedule = if suspended {
            crate::chart::trial::DemandSchedule::new(&[]).expect("empty schedule")
        } else {
            self.workspace.model.schedule()
        };
        if self.workspace.scheduled != Some(schedule) {
            if let Err(error) = self
                .runtime
                .borrow()
                .configure_chart_views(self.receiver, schedule)
            {
                self.control_error = Some(error);
            } else {
                self.workspace.scheduled = Some(schedule);
            }
        }
    }

    fn pane_resource_limits(&self, slot: usize, devices: usize) -> ResourceLimits {
        let roots = self.workspace.model.roots().count();
        let mut resource = limits(devices.max(1) * roots);
        resource.layer_bytes = match self.workspace.model.mode {
            ChartLayoutMode::Trajectory => view_limits(slot, devices, roots - 1).layer_bytes,
            ChartLayoutMode::Single => ResourceLimits::default().layer_bytes / devices.max(1),
            ChartLayoutMode::DualStacked => {
                let heights = layout::split_heights(
                    f32::from(self.workspace.split.area.get().size.height),
                    self.settings.performance_layout.split_ratio,
                );
                let pixels = heights.map(|height| f64::from((height - 38.0).max(1.0)));
                let share = pixels[slot.min(1)] / (pixels[0] + pixels[1]);
                (ResourceLimits::default().layer_bytes as f64 * share) as usize / devices.max(1)
            }
        };
        resource
    }

    fn configure_workspace_resources(&mut self) {
        let devices = self
            .workspace
            .analysis
            .as_ref()
            .map(|a| a.input.datasets.len())
            .or_else(|| self.workspace.latest.as_ref().map(|p| p.datasets.len()))
            .unwrap_or(self.selected.len())
            .max(1);
        let topology = (
            self.workspace.model.mode,
            self.workspace.model.roots().count(),
            devices,
        );
        if self.workspace.resource_topology == Some(topology) {
            return;
        }
        for slot in 0..crate::chart::trial::MAX_DEMANDS {
            let limits = self.pane_resource_limits(slot, devices);
            for view in &self.workspace.panes[slot].views {
                view.borrow_mut().set_resource_limits(limits.clone());
            }
        }
        self.workspace.resource_topology = Some(topology);
    }

    pub(super) fn update_pane_layer_limits(&mut self) {
        let devices = self
            .workspace
            .resource_topology
            .map_or(1, |(_, _, devices)| devices);
        for slot in 0..crate::chart::trial::MAX_DEMANDS {
            let bytes = self.pane_resource_limits(slot, devices).layer_bytes;
            for view in &self.workspace.panes[slot].views {
                view.borrow_mut().set_layer_limit(bytes);
            }
            self.workspace.layer_quotas[slot] = bytes;
        }
    }

    /// The mounted layout has published all final pane bounds before Plot
    /// prepaint. Pixel quotas use those bounds; preview frames do no allocation.
    fn reconcile_pane_pixels(&mut self, scale: f32) -> bool {
        if self.workspace.split.dragging() {
            return false;
        }
        let Some(frame) = &self.workspace.interaction else {
            return false;
        };
        let mut pixels = [0_usize; crate::chart::trial::MAX_DEMANDS];
        for pane in self.workspace.model.visible() {
            let bounds = frame.plot_bounds(pane.slot);
            pixels[pane.slot] = self.workspace.panes[pane.slot]
                .views
                .iter()
                .map(|view| view.borrow().layer_bytes_for_bounds(bounds, scale))
                .max()
                .unwrap_or(0);
        }
        let devices = self.workspace.resource_topology.map_or(1, |(_, _, n)| n);
        let total = self.workspace.layer_budget.report().limit;
        let detail = self.workspace.model.is_detail();
        let active = self.workspace.model.active().slot;
        let required = pixels[active].saturating_mul(2).saturating_mul(devices);
        let active_bytes = || {
            self.workspace.panes[active]
                .views
                .iter()
                .map(|view| view.borrow().allocated_layer_bytes())
                .sum::<usize>()
        };
        let mut available = total.saturating_sub(
            self.workspace
                .layer_budget
                .report()
                .used
                .saturating_sub(active_bytes()),
        );
        if detail && required <= total && required > available {
            for (slot, pane) in self.workspace.panes.iter().enumerate() {
                if slot != active {
                    for view in &pane.views {
                        view.borrow_mut().release_pixels();
                    }
                }
            }
            available = total.saturating_sub(
                self.workspace
                    .layer_budget
                    .report()
                    .used
                    .saturating_sub(active_bytes()),
            );
        }
        let sum = pixels.iter().sum::<usize>().max(1);
        let quotas: [usize; crate::chart::trial::MAX_DEMANDS] = std::array::from_fn(|slot| {
            if detail && slot == active {
                available / devices
            } else if !detail && self.workspace.model.mode == ChartLayoutMode::DualStacked {
                (total as u128 * pixels[slot] as u128 / sum as u128) as usize / devices
            } else {
                self.pane_resource_limits(slot, devices).layer_bytes
            }
        });
        // Shrink every retained pane before allowing another pane to expand.
        for (slot, quota) in quotas.iter().copied().enumerate() {
            if self.workspace.model.pane(slot).is_some()
                && quota < self.workspace.layer_quotas[slot]
            {
                for view in &self.workspace.panes[slot].views {
                    let mut view = view.borrow_mut();
                    if view.allocated_layer_bytes() > quota {
                        view.release_pixels();
                    }
                }
            }
        }
        for (slot, bytes) in quotas.into_iter().enumerate() {
            if self.workspace.layer_quotas[slot] != bytes {
                for view in &self.workspace.panes[slot].views {
                    view.borrow_mut().set_layer_limit(bytes);
                }
                self.workspace.layer_quotas[slot] = bytes;
            }
        }
        detail && required <= total && available < required
    }

    pub(super) fn tick_workspace(
        &mut self,
        prefix: Arc<crate::backend::SessionPrefix>,
        mut answers: Vec<(usize, Result<Arc<ChartResult>, String>)>,
        summary: Option<Arc<crate::product::performance_summary::SummaryFrame>>,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut dirty = false;
        let new_prefix = self.workspace.latest.as_ref().is_none_or(|old| {
            old.received_sequence != prefix.received_sequence || old.phase != prefix.phase
        });
        dirty |= self
            .workspace
            .latest
            .as_ref()
            .is_none_or(|old| old.phase != prefix.phase || old.complete != prefix.complete);
        self.workspace.latest = Some(prefix.clone());
        if self.workspace.analysis.is_none()
            && matches!(
                prefix.phase,
                CapturePhase::Paused | CapturePhase::Stopped | CapturePhase::Faulted
            )
        {
            self.workspace.analysis = Some(AnalysisContext {
                input: prefix.clone(),
                range: None,
            });
            dirty = true;
        }
        let final_capture = self.imported.is_none()
            && prefix.phase == CapturePhase::Stopped
            && self.workspace.analysis.as_ref().is_some_and(|analysis| {
                (analysis.input.phase != CapturePhase::Stopped
                    || analysis.input.received_sequence != prefix.received_sequence
                    || analysis.input.complete != prefix.complete
                    || analysis.input.datasets.iter().zip(&prefix.datasets).any(
                        |((_, old), (_, current))| {
                            old.session_revision() != current.session_revision()
                        },
                    ))
                    && analysis.input.generation == prefix.generation
                    && analysis.input.received_sequence <= prefix.received_sequence
                    && analysis.input.datasets.len() == prefix.datasets.len()
                    && analysis.input.datasets.iter().zip(&prefix.datasets).all(
                        |((old_key, old), (key, current))| {
                            old_key == key && old.generation() == current.generation()
                        },
                    )
            });
        if final_capture {
            self.workspace.analysis.as_mut().unwrap().input = prefix.clone();
            self.invalidate_analysis();
            dirty = true;
        }
        let prefix = self
            .workspace
            .analysis
            .as_ref()
            .map_or(prefix, |fixed| fixed.input.clone());
        let request = crate::product::performance_summary::SummaryRequest {
            prefix: prefix.clone(),
            source_version: self.import_identity,
            dataset_cpi: prefix
                .datasets
                .iter()
                .enumerate()
                .map(|(side, (key, _))| (*key, self.performance_cpi(*key, side)))
                .collect(),
            now_ms: crate::capture_lock::now_ms(),
        };
        if let Some(summary) = summary
            && self
                .workspace
                .summary_target
                .as_ref()
                .is_some_and(|target| summary.request.same_input(target))
        {
            let changed = self.workspace.summary.as_ref().is_none_or(|old| {
                !old.request.same_input(&summary.request) || old.speeds != summary.speeds
            });
            self.workspace.summary = Some(summary);
            if changed && let Some(frame) = &self.workspace.interaction {
                frame.notify_summary(cx);
            }
        }
        if new_prefix && let Some(frame) = &self.workspace.interaction {
            frame.notify_summary(cx);
        }
        let due = self.workspace.summary.as_ref().is_some_and(|frame| {
            frame
                .next_refresh_ms
                .is_some_and(|deadline| request.now_ms >= deadline)
                && self
                    .workspace
                    .summary_target
                    .as_ref()
                    .is_none_or(|target| target.now_ms <= frame.request.now_ms)
        });
        if self
            .workspace
            .summary_target
            .as_ref()
            .is_none_or(|target| !target.same_input(&request))
            || due
        {
            self.runtime
                .borrow()
                .submit_summary(self.receiver, request.clone());
            self.workspace.summary_target = Some(request);
        }
        // Capture ACKs, summary and drain continue while the chart demands sleep.
        let minimized = unsafe {
            windows::Win32::UI::WindowsAndMessaging::IsIconic(windows::Win32::Foundation::HWND(
                self.lock.window_id() as *mut _,
            ))
            .as_bool()
        };
        let suspended = minimized || self.menu.coverage >= 1.0;
        self.sync_chart_schedule(suspended);
        if suspended {
            if !self.workspace.suspended {
                self.save_detail_view();
                for slot in 0..crate::chart::trial::MAX_DEMANDS {
                    self.runtime.borrow().worker.remove_view(slot);
                    self.workspace.panes[slot].target = None;
                    for view in &self.workspace.panes[slot].views {
                        view.borrow_mut().close();
                    }
                }
                self.workspace.suspended = true;
            }
            return dirty;
        }
        self.workspace.suspended = false;
        for pane in self.workspace.model.visible() {
            let changed = self.workspace.panes[pane.slot]
                .views
                .iter()
                .fold(false, |changed, view| {
                    view.borrow_mut().take_display_update() || changed
                });
            if changed {
                if let Some(frame) = &self.workspace.interaction {
                    frame.notify_plot(pane.slot, cx);
                } else {
                    dirty = true;
                }
            }
        }
        let status = self.performance_capture_status();
        let backlog = status
            .as_ref()
            .map_or(0, |s| s.captured.saturating_sub(s.received_records));
        let available = self.runtime.borrow().worker.available_bytes();
        if self.runtime.borrow().worker.cache_pressure() {
            for (slot, pane) in self.workspace.panes.iter_mut().enumerate() {
                pane.recent.clear();
                if self.workspace.model.pane(slot).is_none()
                    && (pane.target.is_some() || pane.result.is_some() || !pane.views.is_empty())
                {
                    pane.retire();
                    self.runtime.borrow().worker.remove_view(slot);
                }
            }
        }
        let new_input = self.workspace.model.visible().any(|pane| {
            self.workspace.panes[pane.slot]
                .target
                .as_ref()
                .is_none_or(|target| {
                    target.prefix.received_sequence != prefix.received_sequence
                        || target.prefix.generation != prefix.generation
                        || target.source_version != self.import_identity
                        || target.prefix.phase != prefix.phase
                })
        });
        // Completion wakes often arrive between source publications. They must
        // update the presented layer, not spend the next input's admission slot.
        let admit_preview = !new_input
            || self.workspace.pacing.admit(
                std::time::Instant::now(),
                prefix.phase == CapturePhase::Collecting,
                backlog,
                available,
            );
        self.configure_workspace_resources();
        if self.settings.monitor_metrics.len() > MAX_MONITORS {
            self.workspace.admission = Some(self.text(
                "保存的监看选择超过三图准入上限，请调整监看选择。",
                "The saved monitor selection exceeds the three-chart limit. Adjust the selection.",
            ).into());
        }
        for slot in 0..crate::chart::trial::MAX_DEMANDS {
            let Some(pane) = self.workspace.model.pane(slot) else {
                continue;
            };
            if !admit_preview && self.workspace.panes[slot].target.is_some() {
                continue;
            }
            let spec = pane.spec;
            if !prefix
                .datasets
                .iter()
                .any(|(_, snapshot)| snapshot.event_count() > 0)
            {
                continue;
            }
            let mut parameters = self.settings.parameters(
                spec.metric,
                spec.histogram,
                self.logical,
                self.parameter_version,
            );
            if spec.histogram {
                parameters.histogram = Some(self.pane_histogram_spec(pane));
            }
            let request = ChartRequest {
                id: self.next_request,
                source_version: self.import_identity,
                prefix: prefix.clone(),
                parameters,
                dataset_cpi: prefix
                    .datasets
                    .iter()
                    .enumerate()
                    .map(|(side, (key, _))| (*key, self.performance_cpi(*key, side)))
                    .collect(),
                secondary_metric: crate::product::secondary_metric(spec.metric, spec.histogram),
                kind: crate::product::plot_kind(
                    spec.metric,
                    usize::from(!PlotOptions::for_metric(spec.metric).lines),
                    spec.histogram,
                ),
                view: if spec.histogram || matches!(spec.metric, 2..=4 | 6..=8 | 11..=12 | 15) {
                    ViewMode::FullSession
                } else {
                    ViewMode::Follow {
                        window_ms: self.settings.follow_window_ms,
                    }
                },
                analysis: Some(crate::product::performance_analysis::PlotAnalysis {
                    range: self.workspace.analysis.as_ref().and_then(|a| a.range),
                    options: self.pane_options(pane),
                }),
            };
            let available = self.runtime.borrow().worker.available_chart_bytes();
            let recovered = self.workspace.panes[slot]
                .failure
                .as_ref()
                .is_some_and(|(message, before)| message.contains("budget") && available > *before);
            if changed(self.workspace.panes[slot].target.as_ref(), &request) || recovered {
                self.next_request += 1;
                let cached = self.reusable_pane_result(slot, &request);
                let answer = if let Some(result) = cached {
                    answers.push((slot, Ok(result)));
                    Ok(())
                } else {
                    let answer = self.runtime.borrow_mut().submit_monitor(
                        self.receiver,
                        slot,
                        request.clone(),
                    );
                    self.workspace.submitted[slot] += u64::from(answer.is_ok());
                    answer
                };
                if let Err(error) = answer {
                    self.workspace.panes[slot].failure = Some((error.clone(), available));
                    self.control_error = Some(error);
                    dirty = true;
                } else {
                    self.workspace.panes[slot].target = Some(request);
                    self.workspace.panes[slot].failure = None;
                }
            }
        }
        for (slot, answer) in answers {
            if slot >= crate::chart::trial::MAX_DEMANDS {
                continue;
            }
            match answer {
                Ok(result)
                    if self.workspace.panes[slot]
                        .target
                        .as_ref()
                        .is_some_and(|target| result.eligible_for(target)) =>
                {
                    let previous_error = self.control_error.clone();
                    let initial = self.workspace.panes[slot].views.is_empty();
                    self.workspace.panes[slot].failure = None;
                    self.apply_workspace_pane(slot, result.clone());
                    self.workspace.panes[slot].result = Some(result);
                    dirty |= initial || self.control_error != previous_error;
                    self.workspace.completed[slot] += 1;
                    if self.workspace.model.pane(slot).is_some() {
                        if let Some(frame) = &self.workspace.interaction {
                            frame.notify_plot(slot, cx);
                        } else {
                            dirty = true;
                        }
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    self.workspace.panes[slot].failure = Some((
                        error.clone(),
                        self.runtime.borrow().worker.available_chart_bytes(),
                    ));
                    self.control_error = Some(error);
                    if let Some(frame) = &self.workspace.interaction {
                        frame.notify_plot(slot, cx);
                    }
                    dirty = true;
                }
            }
        }
        if self.sync_trajectory_gap_marks() {
            self.notify_visible_plots(cx);
            dirty = true;
        }
        dirty
    }

    fn reusable_pane_result(&self, slot: usize, target: &ChartRequest) -> Option<Arc<ChartResult>> {
        let pane = &self.workspace.panes[slot];
        pane.result
            .iter()
            .chain(pane.retained.iter())
            .chain(pane.recent.iter())
            .find(|result| {
                if result.stage != crate::chart::ChartStage::Complete {
                    return false;
                }
                let mut previous = result.request.clone();
                previous.view = target.view;
                !changed(Some(&previous), target)
            })
            .map(|result| Arc::new(result.with_view(target.id, target.view)))
    }

    pub(super) fn apply_workspace_pane(&mut self, slot: usize, result: Arc<ChartResult>) {
        let Some(descriptor) = self.workspace.model.pane(slot) else {
            // A hidden fixed input may finish its last bounded turn; keep only its CPU result.
            return;
        };
        let frozen = |phase| {
            matches!(
                phase,
                CapturePhase::Paused | CapturePhase::Stopped | CapturePhase::Faulted
            )
        };
        let (source_changed, axes_changed, entered_analysis) = {
            let pane = &self.workspace.panes[slot];
            let previous = pane
                .result
                .as_ref()
                .or(pane.retained.as_ref())
                .or_else(|| pane.recent.front());
            let source_changed = previous.is_none_or(|previous| {
                previous.request.source_version != result.request.source_version
                    || previous.request.prefix.generation != result.request.prefix.generation
                    || previous.request.prefix.datasets.len()
                        != result.request.prefix.datasets.len()
                    || previous
                        .request
                        .prefix
                        .datasets
                        .iter()
                        .zip(&result.request.prefix.datasets)
                        .any(|((old_key, old), (key, current))| {
                            old_key != key || old.generation() != current.generation()
                        })
            });
            let axes_changed = previous.is_some_and(|previous| {
                !previous.request.same_plot_axes(&result.request)
            });
            let entered_analysis = frozen(result.request.prefix.phase)
                && previous.is_some_and(|previous| !frozen(previous.request.prefix.phase));
            (source_changed, axes_changed, entered_analysis)
        };
        if source_changed {
            // Saved preferences below contain only pane/plot modes.
            self.workspace.detail_viewports.clear();
            self.workspace.overview_viewports.clear();
            self.workspace.histogram_specs.clear();
        }
        // Applying a saved fit to a growing full-session plot would freeze it at its first batch.
        let opens_global = descriptor.spec == PlotSpec::POLLING_RATE
            || (self.workspace.model.detailed() && descriptor.spec.prefers_global_detail());
        let live_follow = matches!(result.request.view, ViewMode::Follow { .. })
            && result.request.prefix.phase == CapturePhase::Collecting;
        let live_auto_view = live_follow || (!frozen(result.request.prefix.phase) && opens_global);
        let key = (descriptor.id, descriptor.spec, self.logical);
        let saved = if source_changed || live_auto_view {
            None
        } else if self.workspace.model.is_detail() {
            self.workspace.detail_viewports.get(&key)
        } else {
            self.workspace.overview_viewports.get(&key)
        }
        .copied()
        .filter(|saved| !opens_global || saved.is_fixed());
        let apply_initial_view = source_changed || axes_changed || (entered_analysis && opens_global);
        let preferred_preset = (!live_auto_view)
            .then(|| self.initial_workspace_preset(descriptor))
            .flatten();
        let mut resources = self.pane_resource_limits(slot, result.datasets.len());
        if self.workspace.layer_quotas[slot] != 0 {
            resources.layer_bytes = self.workspace.layer_quotas[slot];
        }
        let pane = &mut self.workspace.panes[slot];
        if pane.views.len() != result.datasets.len() {
            for view in pane.views.drain(..) {
                view.borrow_mut().close();
            }
        }
        for side in 0..result.datasets.len() {
            if let Some(view) = pane.views.get(side) {
                let mut view = view.borrow_mut();
                view.set_theme(self.settings.dark, self.settings.english);
                if let Err(error) = view.set_result(result.clone()) {
                    self.control_error = Some(error);
                }
                view.enable_trajectory();
                if apply_initial_view {
                    if let Some(viewport) = saved {
                        view.restore_viewport(viewport);
                    } else if let Some(preset) = preferred_preset {
                        apply_plot_preset(&mut view, preset);
                    }
                }
            } else {
                let view = (|| {
                    let saved = pane
                        .views
                        .first()
                        .map(|view| view.borrow().saved_viewport())
                        .or(saved);
                    let mut view =
                        ChartView::with_resource_limits(result.clone(), resources.clone())?;
                    view.set_display_service(self.runtime.borrow().worker.display_service());
                    view.set_layer_budget(self.workspace.layer_budget.clone());
                    view.select_dataset(side)?;
                    view.set_theme(self.settings.dark, self.settings.english);
                    view.enable_trajectory();
                    if !live_auto_view {
                        if let Some(viewport) = saved {
                            view.restore_viewport(viewport);
                        } else if let Some(preset) = preferred_preset {
                            apply_plot_preset(&mut view, preset);
                        }
                    }
                    Ok::<_, String>(Rc::new(RefCell::new(view)))
                })();
                match view {
                    Ok(view) => pane.views.push(view),
                    Err(error) => self.control_error = Some(error),
                }
            }
        }
        if let Some((generation, viewport)) = pane.capture_viewport
            && generation == result.request.prefix.generation
        {
            for view in &pane.views {
                if let Err(error) = view.borrow_mut().start_trajectory(viewport) {
                    self.control_error = Some(error);
                }
            }
            pane.capture_viewport = None;
        }
    }

    pub(super) fn initial_workspace_preset(
        &self,
        pane: PaneDescriptor,
    ) -> Option<PlotViewPreference> {
        self.settings
            .performance_plot_preferences
            .view_preset(pane.id.plot_preference_pane(), pane.spec)
            .or_else(|| {
                if self.workspace.model.detailed() && pane.spec.prefers_global_detail() {
                    Some(PlotViewPreference::Global)
                } else if self.workspace.model.is_detail() && pane.spec.supports_focus() {
                    Some(PlotViewPreference::Focus)
                } else {
                    None
                }
            })
    }

    fn render_workspace_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let palette = design::Palette::for_theme(self.settings.dark);
        let phase = self
            .workspace
            .analysis
            .as_ref()
            .map(|analysis| analysis.input.phase)
            .or_else(|| self.runtime.borrow().status().map(|status| status.phase))
            .unwrap_or(crate::backend::CapturePhase::Empty);
        let locked = self.lock.locked();
        let pending = self.runtime.borrow().pending_action().is_some();
        let configurable = self.layout_configurable();
        let viewport_width = f32::from(window.viewport_size().width);
        let gutter = (viewport_width * 0.014).clamp(16.0, 28.0);
        let detail = self.workspace.model.is_detail();
        let mut actions = div().flex().items_center().gap(px(8.0));
        for (action, chinese, english) in [("stop", "结束", "End"), ("reset", "重置", "Reset")]
        {
            let enabled = !pending
                && match action {
                    "stop" => matches!(
                        phase,
                        crate::backend::CapturePhase::Collecting
                            | crate::backend::CapturePhase::Paused
                    ),
                    "reset" => {
                        !locked
                            && (phase != crate::backend::CapturePhase::Empty
                                || self.imported.is_some()
                                || !self.workspace.groups.is_empty())
                    }
                    _ => true,
                };
            actions = actions.child(
                compact_button_with_hover(
                    action,
                    self.text(chinese, english),
                    palette,
                    false,
                    enabled,
                    move |style| {
                        style
                            .bg(rgb(palette.hover))
                            .text_color(rgb(palette.accent_hover))
                    },
                )
                .text_color(rgb(palette.accent))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .map(|button| {
                    #[cfg(feature = "ui-restoration-probe")]
                    let button = button.relative().child(probe::control_bounds(
                        self.workspace.capture_controls[if action == "stop" { 1 } else { 2 }]
                            .clone(),
                    ));
                    button
                })
                .on_click(cx.listener(move |host, _, _, cx| {
                    if enabled {
                        host.capture_command(action);
                        cx.notify();
                    }
                })),
            );
        }
        if locked || (phase == crate::backend::CapturePhase::Paused && self.imported.is_none()) {
            let action = if locked { "pause" } else { "resume" };
            let enabled = !pending && (locked || self.performance_devices_available());
            actions = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    compact_button(
                        action,
                        if locked {
                            self.text("暂停 · S", "Pause · S")
                        } else {
                            self.text("继续 · S", "Resume · S")
                        },
                        palette,
                        false,
                        enabled,
                    )
                    .map(|button| {
                        #[cfg(feature = "ui-restoration-probe")]
                        let button = button.relative().child(probe::control_bounds(
                            self.workspace.capture_controls[0].clone(),
                        ));
                        button
                    })
                    .on_click(cx.listener(move |host, _, _, cx| {
                        if enabled {
                            host.capture_command(action);
                            cx.notify();
                        }
                    })),
                )
                .child(actions);
        }
        let actions = actions.window_control_area(gpui::WindowControlArea::Client);
        let back = compact_button(
            "chart-back",
            if detail {
                self.text("← 总览", "← Overview")
            } else {
                self.text("← 设备配置", "← Setup")
            },
            palette,
            true,
            !locked && !pending,
        )
        .window_control_area(gpui::WindowControlArea::Client)
        .on_click(cx.listener(|host, _, window, cx| {
            if host.lock.locked() || host.runtime.borrow().pending_action().is_some() {
                return;
            }
            if host.workspace.model.is_detail() {
                host.show_plot_overview();
                cx.notify();
            } else {
                host.return_to_performance_setup(window, cx);
                window.remove_window();
            }
        }));
        let mut monitor_choices = div().flex().flex_col().gap(px(4.0));
        if self.workspace.monitor_menu {
            for index in catalog() {
                let (_, chinese, english) = METRICS[index];
                let selected = self.settings.monitor_metrics.contains(&index);
                monitor_choices = monitor_choices.child(
                    toggle_row(
                        format!("monitor-option-{index}"),
                        self.text(chinese, english),
                        palette,
                        selected,
                        configurable,
                    )
                    .on_click(cx.listener(move |host, _, _, cx| {
                        if configurable {
                            host.toggle_monitor(index);
                            cx.notify();
                        }
                    })),
                );
            }
        }
        let choices = div()
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.0))
            .child(
                menu_trigger(
                    "workspace-analysis",
                    self.text("查看详细图表", "View detailed charts"),
                    palette,
                    self.workspace.detail_menu,
                    configurable
                        && (self.workspace.model.detailed() || self.workspace.analysis.is_some()),
                )
                .on_click(cx.listener(|host, _, _, cx| {
                    if (host.workspace.model.detailed() || host.workspace.analysis.is_some())
                        && !host.lock.locked()
                        && host.runtime.borrow().pending_action().is_none()
                    {
                        host.workspace.detail_menu = !host.workspace.detail_menu;
                        host.workspace.marks_menu = false;
                        host.workspace.plot_menu = None;
                        host.workspace.mode_menu = false;
                        host.workspace.monitor_menu = false;
                        host.workspace.data_menu = false;
                        cx.notify();
                    }
                }))
                .map(|button| div().relative().child(button))
                .when(self.workspace.detail_menu, |row| {
                    row.child(gpui::deferred(self.analysis_menu(cx)).with_priority(3))
                }),
            )
            .child(
                menu_trigger(
                    "workspace-data",
                    self.text("数据导入与导出", "Import & export"),
                    palette,
                    self.workspace.data_menu,
                    configurable,
                )
                .on_click(cx.listener(|host, _, _, cx| {
                    if !host.lock.locked() && host.runtime.borrow().pending_action().is_none() {
                        host.workspace.data_menu = !host.workspace.data_menu;
                        host.workspace.marks_menu = false;
                        host.workspace.detail_menu = false;
                        host.workspace.monitor_menu = false;
                        cx.notify();
                    }
                }))
                .map(|button| div().relative().child(button))
                .when(self.workspace.data_menu, |row| {
                    row.child(gpui::deferred(self.analysis_data_menu(cx)).with_priority(3))
                }),
            )
            .when(
                !detail && self.workspace.model.mode == ChartLayoutMode::Trajectory,
                |choices| {
                    choices.child(
                        menu_trigger(
                            "workspace-monitors",
                            format!(
                                "{} {} / 3",
                                self.text("实时图表", "Live charts"),
                                self.settings.monitor_metrics.len()
                            ),
                            palette,
                            self.workspace.monitor_menu,
                            configurable && !detail,
                        )
                        .on_click(cx.listener(move |host, _, _, cx| {
                            if configurable && !detail {
                                host.workspace.monitor_menu = !host.workspace.monitor_menu;
                                host.workspace.marks_menu = false;
                                host.workspace.detail_menu = false;
                                host.workspace.data_menu = false;
                                host.device_menu = false;
                                cx.notify();
                            }
                        }))
                        .map(|button| div().relative().child(button))
                        .when(self.workspace.monitor_menu, |row| {
                            row.child(
                                gpui::deferred(
                                    div()
                                        .absolute()
                                        .top(px(42.0))
                                        .left_0()
                                        .w(px(292.0))
                                        .max_h(px(520.0))
                                        .id("workspace-monitor-popup")
                                        .rounded(design::radius(design::RADIUS_SURFACE))
                                        .shadow_md()
                                        .overflow_y_scroll()
                                        .p(px(8.0))
                                        .bg(rgb(palette.panel))
                                        .border_1()
                                        .border_color(rgb(palette.hairline))
                                        .occlude()
                                        .on_mouse_down_out(cx.listener(|host, _, _, cx| {
                                            host.workspace.monitor_menu = false;
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(6.0))
                                                .text_size(px(12.0))
                                                .text_color(rgb(palette.muted))
                                                .child(self.text(
                                                    "选择侧栏图表，最多 3 项",
                                                    "Choose up to 3 sidebar charts",
                                                )),
                                        )
                                        .when_some(
                                            self.workspace.admission.clone(),
                                            |row, message| {
                                                row.child(
                                                    div()
                                                        .px(px(8.0))
                                                        .py(px(6.0))
                                                        .text_size(px(12.0))
                                                        .text_color(rgb(palette.accent_hover))
                                                        .child(message),
                                                )
                                            },
                                        )
                                        .child(monitor_choices),
                                )
                                .with_priority(2),
                            )
                        }),
                    )
                },
            )
            .window_control_area(gpui::WindowControlArea::Client);
        let choices = choices.child(self.chart_mode_picker(cx));
        let analysis = self.workspace_layout_canvas(cx);
        let capture_status = self.performance_capture_status();
        let capture_error = capture_status
            .as_ref()
            .and_then(|status| capture_banner(status, self.settings.english));
        let interrupted = capture_status.as_ref().is_some_and(capture_incomplete);
        let can_restart = interrupted && self.performance_devices_available();
        let state = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.0))
            .text_size(px(13.0))
            .text_color(rgb(palette.muted))
            .child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded_full()
                    .bg(rgb(if locked {
                        palette.accent
                    } else {
                        palette.muted
                    })),
            )
            .child(if pending {
                self.text("处理中…", "Pending…").to_owned()
            } else if interrupted {
                self.text("记录已中断", "Recording interrupted").to_owned()
            } else {
                localized_state(&format!("{phase:?}"), self.settings.english).to_owned()
            })
            .when(
                self.workspace
                    .analysis
                    .as_ref()
                    .map(|analysis| &analysis.input)
                    .or(self.workspace.latest.as_ref())
                    .is_some_and(|prefix| !prefix.complete),
                |row| {
                    row.child(
                        div()
                            .text_color(rgb(0xb04758))
                            .child(self.text("数据不完整", "Incomplete data")),
                    )
                },
            )
            .when(
                self.workspace
                    .analysis
                    .as_ref()
                    .zip(self.workspace.latest.as_ref())
                    .is_some_and(|(analysis, latest)| {
                        analysis.input.phase != latest.phase
                            || analysis.input.received_sequence != latest.received_sequence
                    }),
                |row| {
                    row.child(
                        compact_button(
                            "adopt-final-prefix",
                            self.text("查看最新结果", "View latest"),
                            palette,
                            false,
                            !locked && !pending,
                        )
                        .h(px(24.0))
                        .border_0()
                        .on_click(cx.listener(|host, _, _, cx| {
                            host.workspace.analysis = None;
                            host.invalidate_analysis();
                            cx.notify();
                        })),
                    )
                },
            );
        let state = state;
        let caption = div()
            .h(px(shell::CAPTION_HEIGHT))
            .w_full()
            .flex()
            .flex_shrink_0()
            .items_center()
            .border_b_1()
            .border_color(rgb(palette.hairline))
            .window_control_area(gpui::WindowControlArea::Drag)
            .child(
                div()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .pl(px(gutter - 12.0))
                    .pr(px(16.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(8.0))
                            .child(back)
                            .child(choices),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.0))
                            .text_color(rgb(palette.muted))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(
                                (if self.file_busy {
                                    self.text("正在处理文件…", "Processing file…")
                                } else if let Some(message) = &self.file_message {
                                    message.as_str()
                                } else if locked {
                                    self.text("右键或 Esc 暂停", "Right click or Esc to pause")
                                } else if self.workspace.model.detailed() {
                                    ""
                                } else if self.workspace.analysis.is_some() && self.workspace.model.visible().any(|pane| {
                                    pane.spec == PlotSpec::TRAJECTORY && self.pane_options(pane).gaps
                                }) {
                                    self.text("点击空隙锁定详情", "Click a gap to pin its details")
                                } else if self.imported.is_some() {
                                    self.text("点击图表标题查看详情", "Click a chart title for details")
                                } else if phase == crate::backend::CapturePhase::Paused {
                                    self.text(
                                        "点标题看详情 · 拖动平移 · 滚轮缩放",
                                        "Click a title for details · Drag to pan · Scroll to zoom",
                                    )
                                } else if phase == crate::backend::CapturePhase::Stopped {
                                    self.text("按 S 开始新记录", "Press S for a new recording")
                                } else {
                                    ""
                                })
                                .to_owned(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(16.0))
                            .window_control_area(gpui::WindowControlArea::Client)
                            .child(state)
                            .child(actions),
                    ),
            )
            .child(
                caption_button("chart-minimize", "−", palette)
                    .on_click(|_, window, _| window.minimize_window()),
            )
            .child(
                caption_button(
                    "chart-maximize",
                    if window.is_maximized() { "▢" } else { "□" },
                    palette,
                )
                .on_click(|_, window, _| shell::toggle_maximize(window)),
            )
            .child(
                caption_button("chart-close", "×", palette).on_click(cx.listener(
                    |host, _, window, cx| {
                        host.return_to_performance_setup(window, cx);
                        window.remove_window();
                    },
                )),
            );
        let body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(px(gutter))
            .pt(px(8.0))
            .pb(px(8.0))
            .gap(px(6.0))
            .when_some(
                capture_control_error(
                    &self.control_error,
                    capture_status.as_ref(),
                    self.settings.english,
                ),
                |row, message| {
                    row.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(0xb04758))
                            .child(message),
                    )
                },
            )
            .when_some(capture_error, |row, message| {
                row.child(
                    div()
                        .min_h(px(36.0))
                        .flex()
                        .items_center()
                        .gap(px(16.0))
                        .border_b_1()
                        .border_color(rgb(palette.hairline))
                        .pb(px(6.0))
                        .text_size(px(13.0))
                        .line_height(px(20.0))
                        .text_color(rgb(palette.muted))
                        .child(div().flex_1().min_w_0().child(message))
                        .when(interrupted, |notice| {
                            notice.child(
                                compact_button(
                                    "restart-interrupted-capture",
                                    if can_restart {
                                        self.text("开始新记录 · S", "New recording · S")
                                    } else {
                                        self.text("选择设备", "Select device")
                                    },
                                    palette,
                                    false,
                                    configurable,
                                )
                                .flex_shrink_0()
                                .when(cfg!(feature = "ui-restoration-probe"), |button| {
                                    #[cfg(feature = "ui-restoration-probe")]
                                    let button = button.child(super::probe::control_bounds(
                                        self.workspace.recovery_control.clone(),
                                    ));
                                    button
                                })
                                .on_click(cx.listener(
                                    move |host, _, window, cx| {
                                        if configurable && can_restart {
                                            host.capture_command("start");
                                            cx.notify();
                                        } else if configurable {
                                            host.return_to_performance_setup(window, cx);
                                            window.remove_window();
                                        }
                                    },
                                )),
                            )
                        }),
                )
            })
            .child(analysis);
        div()
            .id("live-workspace")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.background))
            .text_color(rgb(palette.text))
            .font(design::ui_font())
            .text_size(px(13.0))
            .child(caption)
            .child(body)
    }

    fn workspace_summary_text(&self) -> String {
        let summary_prefix = self
            .workspace
            .analysis
            .as_ref()
            .map(|analysis| &analysis.input)
            .or_else(|| {
                self.workspace
                    .summary
                    .as_ref()
                    .filter(|summary| {
                        summary.request.source_version == self.import_identity
                            && self.workspace.latest.as_ref().is_some_and(|latest| {
                                latest.generation == summary.request.prefix.generation
                                    && latest.phase == summary.request.prefix.phase
                            })
                    })
                    .map(|summary| &summary.request.prefix)
            })
            .or(self.workspace.latest.as_ref())
            .filter(|prefix| !prefix.datasets.is_empty());
        summary_prefix.map_or_else(
            || {
                (0..self.selected.len().max(1))
                    .map(|side| {
                        format!(
                            "{}\t{}:0\t{}:0.00 cm\t{}:—",
                            ["A", "B", "C"][side.min(2)],
                            self.text("报告", "reports"),
                            self.text("路径", "path"),
                            self.text("速度", "speed"),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            },
            |prefix| {
                prefix
                    .datasets
                    .iter()
                    .enumerate()
                    .map(|(side, (key, snapshot))| {
                        let cpi = self.performance_cpi(*key, side);
                        let path_cm = cpi.map_or("—".into(), |cpi| {
                            format!("{:.2} cm", snapshot.summary_path_counts() * 2.54 / cpi)
                        });
                        let speed = self
                            .workspace
                            .summary
                            .as_ref()
                            .filter(|summary| {
                                summary.request.source_version == self.import_identity
                                    && summary.request.dataset_cpi.get(side) == Some(&(*key, cpi))
                                    && summary.request.prefix.generation == prefix.generation
                                    && summary.request.prefix.received_sequence
                                        == prefix.received_sequence
                                    && summary.request.prefix.phase == prefix.phase
                            })
                            .and_then(|summary| summary.speeds.get(side).copied().flatten());
                        format!(
                            "{}\t{}:{}\t{}:{}\t{}:{}",
                            ["A", "B", "C"][side.min(2)],
                            self.text("报告", "reports"),
                            snapshot.event_count(),
                            self.text("路径", "path"),
                            path_cm,
                            self.text("速度", "speed"),
                            speed.map_or("—".into(), |v| format!("{v:.3} m/s"))
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            },
        )
    }

    pub(super) fn select_workspace_device(&mut self, side: usize, key: u32) {
        if side > 1
            || self.performance_setup_blocked()
            || !self
                .runtime
                .borrow()
                .device_catalog
                .can_choose(key, self.selected.get(1 - side).copied())
        {
            return;
        }
        if self.selected.get(side) == Some(&key) {
            return;
        }
        if side < self.selected.len() {
            self.selected[side] = key;
        } else if side == self.selected.len() {
            self.selected.push(key);
        } else {
            return;
        }
        self.workspace.setup_requests.open_after_devices = false;
        self.runtime.borrow_mut().preferred_device = self.selected.first().copied();
        let pending = self.runtime.borrow().pending_action();
        match pending {
            // Reset clears the previous session independently of the chosen device keys.
            Some("reset") => {}
            Some("discover") => {
                self.invalidate_analysis();
                self.runtime.borrow_mut().request_page_reset();
            }
            _ => self.capture_command("reset"),
        }
    }
}

/// Quiet menu rows: only hover, selection, and focus need a visible surface.
pub(super) fn menu_item(
    id: impl Into<gpui::SharedString>,
    label: impl Into<gpui::SharedString>,
    palette: design::Palette,
    selected: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .h(px(34.0))
        .rounded(design::radius(design::RADIUS_COMPACT))
        .px(px(12.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_start()
        .gap(px(7.0))
        .text_size(px(13.0))
        .line_height(px(20.0))
        .font_weight(if selected {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::NORMAL
        })
        .text_color(rgb(palette.text))
        .when(selected, |item| item.bg(rgb(palette.control_selected)))
        // Reserve the focus outline without outlining every menu item.
        .border_1()
        .border_color(gpui::transparent_black())
        .when(enabled, |item| {
            item.focusable()
                .cursor_pointer()
                .hover(move |style| {
                    style.bg(rgb(if selected {
                        palette.control_selected
                    } else {
                        palette.hover
                    }))
                })
                .active(move |style| style.bg(rgb(palette.control_selected)))
                .focus_visible(move |style| style.border_color(rgb(palette.accent)))
        })
        .when(!enabled, |item| item.opacity(0.35))
        .child(div().min_w_0().max_w_full().child(label.into()))
}

pub(super) fn menu_trigger(
    id: impl Into<gpui::SharedString>,
    label: impl Into<gpui::SharedString>,
    palette: design::Palette,
    open: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    menu_item(id, label, palette, open, enabled)
        .font_weight(gpui::FontWeight::NORMAL)
        .text_color(rgb(if open {
            palette.accent_hover
        } else {
            palette.text
        }))
        .child(design::chevron(open, palette))
}

pub(super) fn compact_button(
    id: impl Into<gpui::SharedString>,
    label: impl Into<gpui::SharedString>,
    palette: design::Palette,
    primary: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    compact_button_with_hover(id, label, palette, primary, enabled, move |style| {
        style.bg(rgb(if primary {
            palette.accent_hover
        } else {
            palette.hover
        }))
    })
}

pub(super) fn view_preset_button(
    id: impl Into<gpui::SharedString>,
    label: impl Into<gpui::SharedString>,
    palette: design::Palette,
    selected: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    compact_button_with_hover(id, label, palette, false, enabled, move |style| {
        style.bg(rgb(if selected {
            palette.control_selected
        } else {
            palette.hover
        }))
    })
    .when(selected, |button| {
        button
            .bg(rgb(palette.control_selected))
            .text_color(rgb(palette.text))
            .font_weight(gpui::FontWeight::SEMIBOLD)
    })
}

fn compact_button_with_hover(
    id: impl Into<gpui::SharedString>,
    label: impl Into<gpui::SharedString>,
    palette: design::Palette,
    primary: bool,
    enabled: bool,
    hover: impl FnOnce(gpui::StyleRefinement) -> gpui::StyleRefinement,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .h(px(34.0))
        .rounded(design::radius(design::RADIUS_CONTROL))
        .px(px(12.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.0))
        .text_size(px(13.0))
        .line_height(px(20.0))
        .font_weight(if primary {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::NORMAL
        })
        .when(primary, |button| button.bg(rgb(palette.accent)))
        .text_color(rgb(if primary {
            palette.accent_text
        } else {
            palette.text
        }))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(enabled, |button| {
            button
                .focusable()
                .cursor_pointer()
                .hover(hover)
                .active(move |style| {
                    style.bg(rgb(if primary {
                        palette.accent
                    } else {
                        palette.control_selected
                    }))
                })
                .focus_visible(move |style| {
                    style.border_color(rgb(if primary {
                        palette.accent_text
                    } else {
                        palette.accent
                    }))
                })
        })
        .when(!enabled, |button| button.opacity(0.35))
        .child(div().min_w_0().max_w_full().child(label.into()))
}

pub(super) fn toggle_indicator(selected: bool, palette: design::Palette) -> gpui::Div {
    div()
        .w(px(28.0))
        .h(px(16.0))
        .flex_shrink_0()
        .rounded_full()
        .relative()
        .bg(rgb(if selected {
            palette.accent
        } else {
            palette.muted
        }))
        .child(
            div()
                .absolute()
                .top(px(3.0))
                .left(px(if selected { 15.0 } else { 3.0 }))
                .size(px(10.0))
                .rounded_full()
                .bg(rgb(0xffffff)),
        )
}

pub(super) fn toggle_row(
    id: impl Into<gpui::SharedString>,
    label: impl Into<gpui::SharedString>,
    palette: design::Palette,
    selected: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    menu_item(id, label, palette, selected, enabled)
        .h(px(36.0))
        .px(px(8.0))
        .justify_between()
        .gap(px(12.0))
        .when(!enabled, |row| row.opacity(0.4))
        .child(toggle_indicator(selected, palette))
}

fn caption_button(
    id: &'static str,
    label: &'static str,
    palette: design::Palette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .group(id)
        .w(px(44.0))
        .h(px(shell::CAPTION_HEIGHT - 1.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .font_family(design::DISPLAY_FONT)
        .text_size(px(18.0))
        .window_control_area(gpui::WindowControlArea::Client)
        .cursor_pointer()
        .hover(move |style| {
            if id == "chart-close" {
                style.bg(rgb(0xc42b3b)).text_color(rgb(0xffffff))
            } else {
                style.bg(rgb(palette.hover))
            }
        })
        .active(|style| style.opacity(0.7))
        .child(
            design::window_icon(label)
                .text_color(rgb(palette.text))
                .when(id == "chart-close", |icon| {
                    icon.group_hover(id, |style| style.text_color(rgb(0xffffff)))
                }),
        )
}

pub(super) fn capture_control_error(
    control: &Option<String>,
    status: Option<&crate::backend::AppStatus>,
    english: bool,
) -> Option<String> {
    // A late rejection after hot-unplug is already explained by the recovery banner.
    // Keep the raw reply and all unrelated diagnostics; do not filter individual lines.
    if status.is_some_and(|status| {
        status.capture_fault == Some(crate::backend::CaptureFault::DeviceDisconnected)
            && capture_status_error(status).is_some()
    }) && matches!(
        control.as_deref(),
        Some(CAPTURE_SELECTION_UNAVAILABLE | CAPTURE_RESUME_UNAVAILABLE)
    ) {
        return None;
    }
    localized_ui_error(control, &None, english)
}

fn capture_banner(status: &crate::backend::AppStatus, english: bool) -> Option<String> {
    let message = capture_status_error(status)?;
    if status.capture_fault == Some(crate::backend::CaptureFault::DeviceDisconnected) {
        let connected = !status.selected_device_keys.is_empty()
            && status
                .selected_device_keys
                .iter()
                .all(|key| status.devices.iter().any(|device| device.key == *key));
        return Some(match (connected, english) {
            (false, false) => "鼠标连接已中断，记录已停止。重新连接并选择设备后，开始新记录。",
            (false, true) => "Mouse connection interrupted. Reconnect and select a device, then start a new recording.",
            (true, false) => "鼠标已重新连接，上次记录仍不完整。开始新记录以继续。",
            (true, true) => "Mouse reconnected. The previous recording is incomplete. Start a new recording to continue.",
        }.to_owned());
    }
    let message = localized_capture_error(message, english);
    let title = match (capture_incomplete(status), english) {
        (true, false) => "采集中断：",
        (true, true) => "Capture interrupted:",
        (false, false) => "采集提示：",
        (false, true) => "Capture notice:",
    };
    Some(format!("{title} {message}"))
}

pub(super) fn legend(
    label: impl Into<gpui::SharedString>,
    color: u32,
    palette: design::Palette,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(12.0))
        .text_color(rgb(palette.muted))
        .child(div().w(px(12.0)).h(px(2.0)).bg(rgb(color)))
        .child(label.into())
}


pub(super) fn catalog() -> [usize; 20] {
    // The original display order, followed by native-only component metrics.
    [
        0, 1, 17, 5, 8, 13, 14, 19, 16, 9, 10, 18, 11, 6, 7, 3, 4, 2, 12, 15,
    ]
}

pub(super) fn chart_canvas(
    views: Vec<Rc<RefCell<ChartView>>>,
    outcome: Option<Arc<Mutex<WindowSmokeReport>>>,
    dark: bool,
    english: bool,
    locked_report: Option<(u32, usize)>,
    on_prepare: impl Fn(f32, &mut gpui::App) -> bool + 'static,
    on_frame: impl Fn(Option<u64>, &mut Window, &mut gpui::App) + 'static,
    on_pan: impl Fn(Rc<RefCell<ChartView>>, &mut gpui::App) + 'static,
) -> gpui::Div {
    let prepare = views.clone();
    let paint = views.clone();
    let on_pan = Rc::new(on_pan);
    div().size_full().flex_1().min_h_0().relative().child(
        canvas(
            move |bounds, window, cx| {
                if on_prepare(window.scale_factor(), cx) {
                    window.request_animation_frame();
                }
                let grouped = prepare.len() > 1;
                // All visible datasets finish one common result before advancing together.
                let mut target = prepare.iter().find_map(|view| view.borrow().group_target());
                for (index, view) in prepare.iter().enumerate() {
                    let mut view = view.borrow_mut();
                    view.set_overlay(index > 0);
                    view.set_theme(dark, english);
                    if index > 0 {
                        view.sync_overlay_viewport(&prepare[0].borrow());
                    }
                    if grouped {
                        view.prepaint_group(bounds, window, target.clone());
                    } else {
                        // A single dataset can publish and start its next layer in one pass.
                        view.prepaint(bounds, window);
                    }
                    if target.is_none() {
                        target = view.group_target();
                    }
                }
                if grouped
                    && let Some(primary) = prepare.first()
                    && prepare
                        .iter()
                        .all(|view| view.borrow().group_ready(&primary.borrow()))
                {
                    for view in &prepare {
                        view.borrow_mut().present_group();
                    }
                }
                if let Some(primary) = prepare.first() {
                    let primary = primary.borrow();
                    for view in prepare.iter().skip(1) {
                        view.borrow_mut()
                            .set_overlay_viewport(primary.presented_viewport());
                    }
                    // Publishing a compatible older group may leave identical pixels but newer data.
                    if prepare
                        .iter()
                        .any(|view| view.borrow().needs_presentation(grouped))
                        && prepare.iter().all(|view| !view.borrow().capacity_blocked())
                    {
                        window.request_animation_frame();
                    }
                }
                on_frame(
                    prepare
                        .first()
                        .and_then(|view| view.borrow().displayed_request_id()),
                    window,
                    cx,
                );
            },
            move |bounds, _, window, cx| {
                for view in &paint {
                    view.borrow_mut().clear_inspection_layout();
                }
                if let Some(blocked) = paint.iter().find(|view| view.borrow().capacity_blocked()) {
                    blocked.borrow_mut().paint(window, cx);
                    return;
                }
                if let Some(view) = paint.first() {
                    let view = view.clone();
                    let owner = window.current_view();
                    let on_pan = on_pan.clone();
                    window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                        if phase == gpui::DispatchPhase::Capture && view.borrow().is_dragging() {
                            if event.pressed_button == Some(gpui::MouseButton::Left) {
                                let moved = view.borrow_mut().move_pointer(event.position);
                                if moved {
                                    on_pan(view.clone(), cx);
                                    cx.notify(owner);
                                }
                                // A pressed chart owns movement even outside its hitbox.
                                cx.stop_propagation();
                            } else {
                                view.borrow_mut().drag_end();
                            }
                        }
                    });
                }
                if paint.is_empty() {
                    let plot = crate::chart_view::workspace_plot_bounds(bounds);
                    let palette = design::Palette::for_theme(dark);
                    for index in 0..=4 {
                        let fraction = index as f32 / 4.0;
                        window.paint_quad(gpui::fill(
                            gpui::Bounds {
                                origin: plot.origin
                                    + gpui::point(plot.size.width * fraction, px(0.0)),
                                size: size(px(1.0), plot.size.height),
                            },
                            rgb(palette.hairline),
                        ));
                        window.paint_quad(gpui::fill(
                            gpui::Bounds {
                                origin: plot.origin
                                    + gpui::point(px(0.0), plot.size.height * fraction),
                                size: size(plot.size.width, px(1.0)),
                            },
                            rgb(palette.hairline),
                        ));
                    }
                }
                let visible = |(index, view): &(usize, &Rc<RefCell<ChartView>>)| {
                    *index == 0 || view.borrow().can_overlay(&paint[0].borrow())
                };
                for (index, view) in paint.iter().enumerate().filter(visible) {
                    view.borrow_mut().paint(window, cx);
                    if index == 0
                        && let Some(outcome) = &outcome
                    {
                        outcome.lock().unwrap().chart = Some(view.borrow().report());
                    }
                }
                if paint.iter().any(|view| view.borrow().aggregated())
                    && let Some(primary) = paint.first()
                {
                    primary.borrow().paint_display_status(window, cx);
                }
                for (_, view) in paint.iter().enumerate().filter(visible) {
                    view.borrow_mut().paint_report_marks(locked_report, window, cx);
                }
                for (_, view) in paint.iter().enumerate().filter(visible) {
                    view.borrow().paint_linked_trajectory_step(window);
                }
            },
        )
        .size_full(),
    )
}

#[cfg(test)]
mod daily_resource_tests {
    use super::*;

    #[test]
    fn dual_device_overview_retains_daily_raw_and_trend_blocks_within_existing_bytes() {
        let limits = limits(8);
        let blocks = 100_000usize.div_ceil(crate::chart::GEOMETRY_BLOCK) * 2;
        assert!(limits.resident_blocks >= blocks);
        assert!(
            blocks
                * crate::chart::GEOMETRY_BLOCK
                * std::mem::size_of::<clicksync_chart::gpu::Instance>()
                <= limits.resident_bytes
        );
        assert!(limits.resident_bytes * 8 <= ResourceLimits::default().resident_bytes);
    }
}

#[cfg(test)]
mod compact_button_tests {
    use super::*;

    #[test]
    fn custom_hover_is_registered_once_only_when_enabled() {
        for dark in [false, true] {
            let palette = design::Palette::for_theme(dark);
            for action in ["stop", "reset"] {
                for primary in [false, true] {
                    for enabled in [false, true] {
                        let calls = std::cell::Cell::new(0);
                        let _button = compact_button_with_hover(
                            action,
                            action,
                            palette,
                            primary,
                            enabled,
                            |style| {
                                calls.set(calls.get() + 1);
                                style
                                    .bg(rgb(palette.selected))
                                    .text_color(rgb(palette.accent_hover))
                            },
                        );
                        assert_eq!(calls.get(), usize::from(enabled));
                        let _default = compact_button(action, action, palette, primary, enabled);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod capture_banner_tests {
    use super::*;

    #[test]
    fn disconnected_start_rejections_use_one_notice_without_hiding_unrelated_errors() {
        let fault = crate::backend::AppStatus {
            capture_fault: Some(crate::backend::CaptureFault::DeviceDisconnected),
            phase: crate::backend::CapturePhase::Faulted,
            complete: false,
            ..Default::default()
        };
        let without_notice = crate::backend::AppStatus {
            capture_fault: fault.capture_fault,
            complete: true,
            ..Default::default()
        };
        assert!(capture_banner(&without_notice, false).is_none());
        for english in [false, true] {
            for error in [CAPTURE_SELECTION_UNAVAILABLE, CAPTURE_RESUME_UNAVAILABLE] {
                let control = Some(error.to_owned());
                assert!(capture_control_error(&control, Some(&fault), english).is_none());
                assert!(capture_banner(&fault, english).is_some());
                assert_eq!(control.as_deref(), Some(error));
                for status in [
                    None,
                    Some(&crate::backend::AppStatus::default()),
                    Some(&without_notice),
                ] {
                    assert_eq!(
                        capture_control_error(&control, status, english).as_deref(),
                        Some(localized_capture_error(error, english))
                    );
                }
            }
            for error in [
                "independent file failure",
                &format!("independent file failure\n{CAPTURE_SELECTION_UNAVAILABLE}"),
            ] {
                let control = Some(error.to_owned());
                assert_eq!(
                    capture_control_error(&control, Some(&fault), english),
                    control
                );
            }
        }
    }

    #[test]
    fn window_handoff_retains_analysis_and_groups_without_window_ownership() {
        let snapshot = Arc::new(
            clicksync_core::Session::default_with_metadata(Default::default())
                .unwrap()
                .snapshot()
                .unwrap(),
        );
        let input = Arc::new(crate::backend::SessionPrefix {
            generation: 7,
            received_sequence: 0,
            received_records: 0,
            phase: crate::backend::CapturePhase::Paused,
            complete: true,
            datasets: vec![(1, snapshot.clone())],
        });
        let mut model = WorkspaceModel::default();
        assert!(model.open_detail(PaneId::Monitor(0), PlotSpec::INTERVAL));
        let workspace = Workspace {
            enabled: true,
            dual: true,
            chart_window: true,
            opening: true,
            closing: true,
            analysis: Some(AnalysisContext {
                input: input.clone(),
                range: Some((1.0, 2.0)),
            }),
            latest: Some(input.clone()),
            model,
            detail_menu: true,
            hidden_datasets: [1001].into(),
            groups: vec![crate::product::performance_analysis::Group {
                key: 1001,
                snapshot: snapshot.clone(),
                cpi: Some(1600.0),
                identity: "comparison".into(),
            }],
            next_group_key: 1001,
            file_epoch: 4,
            ..Default::default()
        };
        let retained = workspace.for_window_handoff();
        assert!(retained.enabled && retained.dual);
        assert!(!retained.chart_window && !retained.opening && !retained.closing);
        assert!(!retained.detail_menu);
        assert!(retained.child.is_none() && retained.return_to.is_none());
        assert!(retained.interaction.is_none() && retained.detail_editors.is_empty());
        assert!(retained.panes.iter().all(|pane| pane.target.is_none()));
        assert!(retained.panes.iter().all(|pane| pane.views.is_empty()));
        assert!(retained.model.is_detail());
        assert_eq!(retained.model.active().slot, 1);
        assert_eq!(retained.model.active().spec, PlotSpec::INTERVAL);
        let analysis = retained.analysis.as_ref().unwrap();
        assert!(Arc::ptr_eq(&analysis.input, &input));
        assert_eq!(analysis.range, Some((1.0, 2.0)));
        assert!(Arc::ptr_eq(retained.latest.as_ref().unwrap(), &input));
        assert!(Arc::ptr_eq(&retained.groups[0].snapshot, &snapshot));
        assert_eq!(retained.groups[0].cpi, Some(1600.0));
        assert_eq!(retained.hidden_datasets, workspace.hidden_datasets);
        assert_eq!(retained.next_group_key, workspace.next_group_key);
        assert_eq!(retained.file_epoch, 5);
        assert_eq!(retained.for_window_handoff().next_group_key, 1001);
    }

    #[test]
    fn a_control_rejection_is_not_a_capture_interruption() {
        let status = crate::backend::AppStatus {
            complete: true,
            error: Some("device selection was rejected".into()),
            ..Default::default()
        };
        assert_eq!(
            capture_banner(&status, true).as_deref(),
            Some("Capture notice: device selection was rejected")
        );
        assert!(
            capture_banner(&status, false)
                .unwrap()
                .starts_with("采集提示：")
        );
        let fault = crate::backend::AppStatus {
            complete: false,
            ..status
        };
        assert!(
            capture_banner(&fault, true)
                .unwrap()
                .starts_with("Capture interrupted:")
        );
        assert!(
            capture_banner(&fault, false)
                .unwrap()
                .starts_with("采集中断：")
        );
    }

    #[test]
    fn reconnect_updates_the_recording_notice_without_repairing_old_data() {
        let mut status = crate::backend::AppStatus {
            phase: crate::backend::CapturePhase::Faulted,
            complete: false,
            selected_device_keys: vec![1],
            capture_fault: Some(crate::backend::CaptureFault::DeviceDisconnected),
            error: Some("changed backend diagnostic wording".into()),
            ..Default::default()
        };
        for english in [false, true] {
            let message = capture_banner(&status, english).unwrap();
            assert!(message.contains(if english { "Reconnect" } else { "重新连接" }));
            assert!(!message.contains("selected input device disconnected"));
            assert!(!message.contains("changed backend diagnostic wording"));
        }
        status
            .devices
            .push(clicksync_core::devices::DeviceDescriptor {
                key: 1,
                ..Default::default()
            });
        for english in [false, true] {
            let message = capture_banner(&status, english).unwrap();
            assert!(message.contains(if english {
                "reconnected"
            } else {
                "重新连接"
            }));
            assert!(message.contains(if english { "incomplete" } else { "不完整" }));
        }
        assert!(!status.complete && capture_incomplete(&status));
        status.error = None;
        status.capture_fault = None;
        status.complete = true;
        status.phase = crate::backend::CapturePhase::Empty;
        assert!(capture_banner(&status, false).is_none());
    }
}
