use crate::chart::{ChartResult, FocusViewport, TimeWindow, ViewMode};
use clicksync_chart::gpu::{
    GpuError, PublishedChartLayer, RenderSpec, Renderer, ResourceLimits, ResourceReport, Viewport,
};
use gpui::{
    App, Bounds, Pixels, Point, TextRun, Window, fill, point, px, rgb, size,
    windows_graphics::WindowsSurface,
};
use serde::Serialize;
use std::{cell::RefCell, rc::Rc, sync::Arc};

mod axes;
mod linked_values;
mod trajectory_gaps;
mod inspection_card;
mod trajectory_hover;
pub(crate) use trajectory_hover::{InspectionAction, InspectionMode, ReportBadges, ReportMarkBadge};
#[cfg(test)]
mod trajectory_tests;
mod value_axis;

const LINKED_POINT_RADIUS: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum ViewPreset {
    Global,
    Focus,
    Follow,
}

#[derive(Clone, Copy)]
pub(crate) struct SavedViewport {
    pub viewport: Viewport,
    preset: Option<ViewPreset>,
    fixed: bool,
    time_context: bool,
}

impl SavedViewport {
    pub(crate) fn is_fixed(self) -> bool {
        self.fixed
    }

    pub(crate) fn has_time_context(self) -> bool {
        self.time_context
    }
}

#[derive(Clone)]
struct Presentation {
    surface: WindowsSurface,
    layer: PublishedChartLayer,
    result: Arc<ChartResult>,
    viewport_revision: u64,
    display: Option<Arc<crate::chart::lod::Display>>,
}

#[derive(Default, Clone, Serialize)]
pub struct ChartViewReport {
    pub completed_frames: u64,
    pub discarded_layers: u64,
    pub device_rebuilds: u64,
    pub pan_events: u64,
    pub zoom_events: u64,
    pub hit_queries: u64,
    pub received_sequence: u64,
    pub processed_end: usize,
    pub layer_end: usize,
    pub device_epoch: u64,
    pub width: u32,
    pub height: u32,
    pub request_id: u64,
    pub axes_request_id: u64,
    pub logical_bounds: [f32; 4],
    pub outer_bounds: [f32; 4],
    pub resources: Option<ResourceReport>,
    pub error: Option<String>,
    pub aggregated: bool,
    pub source_primitives: usize,
    pub display_primitives: usize,
    pub display_resource_wait: bool,
    pub display_state: String,
    pub display_error: Option<String>,
}

pub struct ChartView {
    result: Arc<ChartResult>,
    display_service: Option<Arc<crate::chart::lod::Service>>,
    display_handle: Option<Arc<crate::chart::lod::Handle>>,
    generation_display: Option<Arc<crate::chart::lod::Display>>,
    generation_started: Option<std::time::Instant>,
    generation_draw_start: u64,
    slow_observations: u32,
    last_visible_primitives: u64,
    renderer: Option<Renderer>,
    generation: Option<(Arc<ChartResult>, RenderSpec, u64)>,
    displayed: Option<Presentation>,
    pending_presentation: Option<Presentation>,
    viewport: Viewport,
    // An inspected report can extend the displayed Y range without altering the user's viewport.
    linked_values: linked_values::LinkedValues,
    view_preset: Option<ViewPreset>,
    time_context: bool,
    focus_empty: bool,
    focus_cache: Option<(TimeWindow, FocusViewport)>,
    trajectory_base: Option<Viewport>,
    value_axis: value_axis::Stability,
    viewport_revision: u64,
    bounds: Bounds<Pixels>,
    axis_gutter: f32,
    axes: axes::Cache,
    drag: Option<(Point<Pixels>, Viewport, [bool; 2])>,
    click_or_pan: bool,
    report: ChartViewReport,
    dataset: usize,
    fixed: bool,
    overlay: bool,
    overlay_viewport: Option<Viewport>,
    hover: Option<(usize, clicksync_chart::Point)>,
    inspection: trajectory_hover::Inspection,
    histogram_hover: Option<clicksync_chart::analysis::histogram::HistogramBin>,
    limits: ResourceLimits,
    layer_budget: Option<clicksync_chart::gpu::LayerBudget>,
    resize_preview: bool,
    surface_target: Option<(u32, u32, u64)>,
    capacity_blocked: Option<(u32, u32, u64)>,
    workspace_style: bool,
    dark: bool,
    english: bool,
    trajectory: bool,
    linked: Option<(u64, Vec<clicksync_chart::Point>, Option<usize>)>,
}

impl ChartView {
    pub fn new(result: Arc<ChartResult>) -> Result<Self, String> {
        Self::with_resource_limits(result, ResourceLimits::default())
    }
    pub fn with_resource_limits(
        result: Arc<ChartResult>,
        limits: ResourceLimits,
    ) -> Result<Self, String> {
        let key = result
            .datasets
            .first()
            .ok_or("chart dataset is empty")?
            .device_key;
        let viewport = result.viewport(key)?;
        Ok(Self {
            result,
            display_service: None,
            display_handle: None,
            generation_display: None,
            generation_started: None,
            generation_draw_start: 0,
            slow_observations: 0,
            last_visible_primitives: 0,
            renderer: None,
            generation: None,
            displayed: None,
            pending_presentation: None,
            viewport,
            linked_values: Default::default(),
            view_preset: None,
            time_context: false,
            focus_empty: false,
            focus_cache: None,
            trajectory_base: None,
            value_axis: value_axis::Stability::default(),
            viewport_revision: 1,
            bounds: Bounds::default(),
            axis_gutter: 48.0,
            axes: axes::Cache::default(),
            drag: None,
            click_or_pan: false,
            report: ChartViewReport::default(),
            dataset: 0,
            fixed: false,
            overlay: false,
            overlay_viewport: None,
            hover: None,
            inspection: Default::default(),
            histogram_hover: None,
            limits,
            layer_budget: None,
            resize_preview: false,
            surface_target: None,
            capacity_blocked: None,
            workspace_style: false,
            dark: false,
            english: false,
            trajectory: false,
            linked: None,
        })
    }

    pub(crate) fn set_display_service(&mut self, service: Arc<crate::chart::lod::Service>) {
        self.display_service = Some(service);
    }
    pub(crate) fn take_display_update(&mut self) -> bool {
        self.display_handle
            .as_ref()
            .is_some_and(|h| h.take_changed())
    }
    pub(crate) fn display_failure(&self) -> Option<(bool, String)> {
        let handle = self.display_handle.as_ref()?;
        handle.failure().map(|error| (handle.status() == crate::chart::lod::DisplayStatus::ResourceWait, error))
    }
    pub(crate) fn retry_display(&self) {
        if let Some(handle) = &self.display_handle { handle.retry(); }
    }
    pub(crate) fn aggregated(&self) -> bool {
        self.displayed
            .as_ref()
            .and_then(|p| p.display.as_ref())
            .is_some_and(|d| d.aggregated)
    }
    pub(crate) fn paint_display_status(&self, window: &mut Window, cx: &mut App) {
        window.paint_quad(fill(
            Bounds {
                origin: self.bounds.origin + point(px(4.0), px(4.0)),
                size: size(px(if self.english { 256.0 } else { 164.0 }), px(25.0)),
            },
            rgb(crate::ui::design::Palette::for_theme(self.dark).panel),
        ));
        chart_text(
            if self.english {
                "Aggregated display · exact readout"
            } else {
                "聚合显示 · 读数精确"
            }
            .into(),
            self.bounds.origin + point(px(8.0), px(8.0)),
            window,
            cx,
            self.workspace_style,
            self.dark,
        );
    }
    pub fn report(&self) -> ChartViewReport {
        let mut report = self.report.clone();
        let display_state = self.display_handle.as_ref().map_or(crate::chart::lod::DisplayStatus::Idle, |h| h.status());
        report.display_resource_wait = display_state == crate::chart::lod::DisplayStatus::ResourceWait;
        report.display_state = format!("{display_state:?}");
        report.display_error = self.display_handle.as_ref().and_then(|h| h.failure());
        if let Some(presentation) = &self.displayed {
            let version = &presentation.layer.version;
            report.aggregated = presentation.display.as_ref().is_some_and(|d| d.aggregated);
            report.source_primitives = presentation
                .display
                .as_ref()
                .map_or(0, |d| d.source_primitives);
            report.display_primitives = presentation
                .display
                .as_ref()
                .map_or(0, |d| d.display_primitives);
            report.processed_end = version.processed_end;
            report.layer_end = version.published_end;
            report.request_id = version.spec.request_id;
            report.device_epoch = version.spec.device_epoch;
            report.width = version.spec.width;
            report.height = version.spec.height;
        }
        report
    }
    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn result_for_report(&self) -> Arc<ChartResult> {
        self.result.clone()
    }
    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn preview_value_axis(
        &mut self,
        elapsed: std::time::Duration,
    ) -> Result<(), String> {
        let target = self.result.workspace_viewport(self.dataset_key())?;
        let full = self.result.full_workspace_viewport(self.dataset_key())?;
        let mut viewport = Viewport {
            origin: clicksync_chart::Point {
                x: target.origin.x,
                y: full.origin.y,
            },
            width: target.width,
            height: full.height,
        };
        let mut stability = value_axis::Stability::default();
        let start = std::time::Instant::now();
        let end = elapsed.as_millis() as u64;
        for millis in (0..end).step_by(16).chain(std::iter::once(end)) {
            viewport = stability.update(
                viewport,
                target,
                start + std::time::Duration::from_millis(millis),
                true,
            );
        }
        // Replay the real controller on a virtual result clock, then let the
        // normal native GPU path render each range without running capture.
        self.set_viewport(viewport, true);
        self.view_preset = Some(ViewPreset::Focus);
        Ok(())
    }
    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn convergence_for_report(&self) -> serde_json::Value {
        serde_json::json!({
            "ready": self.ready(),
            "displayed": self.displayed_request_id(),
            "latest": self.result.request.id,
            "latest_stage": format!("{:?}", self.result.stage),
            "latest_phase": format!("{:?}", self.result.request.prefix.phase),
            "presented_stage": self.displayed.as_ref().map(|p| format!("{:?}", p.result.stage)),
            "presented_phase": self.displayed.as_ref().map(|p| format!("{:?}", p.result.request.prefix.phase)),
            "linked_request": self.linked.as_ref().map(|(id, _, _)| *id),
            "linked_points": self.linked.as_ref().map_or(0, |(_, points, _)| points.len()),
            "marker_current": self.linked.as_ref().is_some_and(|(id, points, _)|
                self.displayed_request_id() == Some(*id) && !points.is_empty()),
            "revision": self.viewport_revision,
            "displayed_revision": self.displayed.as_ref().map(|p| p.viewport_revision),
            "displayed_viewport_current": self.displayed.as_ref().map(|p| p.layer.version.spec.viewport == self.viewport()),
            "target": self.group_target().map(|(r, _, revision)| (r.request.id, revision)),
        })
    }
    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn defer_presentation_for_trial(&mut self) {
        assert!(self.ready() && self.group_target().is_none());
        self.pending_presentation = self.displayed.clone();
    }
    pub fn set_result(&mut self, result: Arc<ChartResult>) -> Result<(), String> {
        // Frozen statistics enrich the exact same geometry. Publish metadata
        // with its displayed version without redrawing or reuploading the layer.
        if self.result.request.id == result.request.id
            && self.result.stage == crate::chart::ChartStage::Geometry
            && result.stage == crate::chart::ChartStage::Complete
            && self.result.datasets.len() == result.datasets.len()
            && self
                .result
                .datasets
                .iter()
                .zip(&result.datasets)
                .all(|(a, b)| Arc::ptr_eq(&a.scene, &b.scene))
        {
            for presentation in [&mut self.displayed, &mut self.pending_presentation]
                .into_iter()
                .flatten()
            {
                if presentation.result.request.id == result.request.id
                    && presentation
                        .result
                        .datasets
                        .iter()
                        .zip(&result.datasets)
                        .all(|(old, new)| Arc::ptr_eq(&old.scene, &new.scene))
                {
                    presentation.result = result.clone();
                }
            }
            if let Some((generating, _, _)) = &mut self.generation
                && generating.request.id == result.request.id
                && generating
                    .datasets
                    .iter()
                    .zip(&result.datasets)
                    .all(|(old, new)| Arc::ptr_eq(&old.scene, &new.scene))
            {
                *generating = result.clone();
            }
            self.result = result;
            return Ok(());
        }
        let stage_changed = self.result.stage != result.stage;
        // Identical pixels do not imply identical readout/phase metadata. A
        // frozen result must leave the live presentation even in a fixed view.
        let frozen_publication_changed = result.request.prefix.phase
            != crate::backend::CapturePhase::Collecting
            && (self.result.publication_version() != result.publication_version()
                || self.result.request.prefix.phase != result.request.prefix.phase);
        let result_changed = !Arc::ptr_eq(&self.result, &result);
        if result_changed {
            self.focus_cache = None;
        }
        let range_changed = self.result.request.analysis.as_ref().and_then(|a| a.range)
            != result.request.analysis.as_ref().and_then(|a| a.range);
        let axes_changed = !self.result.request.same_plot_axes(&result.request);
        if range_changed || axes_changed {
            self.value_axis = value_axis::Stability::default();
            if !self.trajectory {
                self.fixed = false;
                self.view_preset = None;
                self.time_context = false;
                self.focus_empty = false;
            }
        }
        if axes_changed {
            self.axis_gutter = 48.0;
        }
        let replaced = self.result.request.source_version != result.request.source_version
            || self.result.request.prefix.generation != result.request.prefix.generation
            || self.result.datasets.get(self.dataset).map(|d| d.device_key)
                != result.datasets.get(self.dataset).map(|d| d.device_key);
        if replaced || axes_changed || range_changed || self.result.request.id != result.request.id {
            self.clear_linked_value_reveal();
        }
        if replaced || axes_changed || range_changed {
            self.display_handle = None;
            self.slow_observations = 0;
            self.last_visible_primitives = 0;
        }
        if replaced {
            self.value_axis = value_axis::Stability::default();
            self.axis_gutter = 48.0;
            self.displayed = None;
            self.pending_presentation = None;
            self.fixed = false;
            self.view_preset = None;
            self.time_context = false;
            self.focus_empty = false;
            self.trajectory_base = None;
        }
        let same_input = !replaced
            && !range_changed
            && Arc::ptr_eq(&self.result.request.prefix, &result.request.prefix)
            && self.result.request.parameters == result.request.parameters
            && self.result.request.dataset_cpi == result.request.dataset_cpi
            && self.result.request.secondary_metric == result.request.secondary_metric
            && self.result.request.kind == result.request.kind
            && self.result.request.view == result.request.view;
        if !self.fixed && !same_input {
            let next = if self.workspace_style {
                result.workspace_viewport(result.datasets[self.dataset].device_key)?
            } else {
                result.viewport(result.datasets[self.dataset].device_key)?
            };
            self.viewport = if self.trajectory && !replaced {
                stable_trajectory(self.trajectory_base.unwrap_or(self.viewport), next)
            } else if self.workspace_style
                && self.is_time_plot()
                && !replaced
                && !range_changed
                && self.result.request.parameters == result.request.parameters
                && self.result.request.dataset_cpi == result.request.dataset_cpi
                && self.result.request.secondary_metric == result.request.secondary_metric
                && self.result.request.kind == result.request.kind
                && self.result.request.view == result.request.view
                && self.result.datasets.len() == result.datasets.len()
                && (matches!(result.request.view, ViewMode::Follow { .. })
                    || (result.request.view == ViewMode::FullSession
                        && !result.request.global_polling_rate_view()
                        && result.request.prefix.phase == crate::backend::CapturePhase::Collecting))
                && self
                    .result
                    .datasets
                    .iter()
                    .zip(&result.datasets)
                    .all(|(old, new)| {
                        // An unchanged empty device does not affect the shared axis.
                        old.geometry.is_empty() == new.geometry.is_empty()
                            && old.value_band_for(self.result.request.view).is_some()
                                == new.value_band_for(result.request.view).is_some()
                    })
            {
                self.value_axis.update(
                    self.viewport,
                    next,
                    std::time::Instant::now(),
                    result.request.prefix.phase == crate::backend::CapturePhase::Collecting,
                )
            } else {
                self.value_axis = value_axis::Stability::default();
                next
            };
            self.trajectory_base = None;
        }
        let unchanged_visible = self.fixed
            && self.result.request.source_version == result.request.source_version
            && self.result.request.prefix.generation == result.request.prefix.generation
            && self.result.request.parameters == result.request.parameters
            && self.result.request.dataset_cpi == result.request.dataset_cpi
            && self.result.request.secondary_metric == result.request.secondary_metric
            && self.result.request.kind == result.request.kind
            && self.result.request.analysis == result.request.analysis
            && same_visible_geometry(
                &self.result.datasets[self.dataset],
                &result.datasets[self.dataset],
                self.viewport(),
            );
        self.result = result;
        if !self.fixed {
            self.view_preset = self.default_view_preset();
            self.time_context = false;
            self.focus_empty = false;
        } else if result_changed && self.view_preset == Some(ViewPreset::Focus) {
            self.focus_empty = !self.time_window_has_data(self.viewport.into());
        }
        if !unchanged_visible || stage_changed || frozen_publication_changed {
            self.viewport_revision += 1;
        }
        Ok(())
    }
    pub fn close(&mut self) {
        self.display_handle = None;
        self.generation_display = None;
        self.generation_started = None;
        self.surface_target = None;
        self.axes = axes::Cache::default();
        self.drag = None;
        self.linked = None;
        self.clear_linked_value_reveal();
        self.displayed = None;
        self.pending_presentation = None;
        self.generation = None;
        self.renderer = None;
        self.capacity_blocked = None;
        self.report.error = None;
    }
    pub fn set_resource_limits(&mut self, limits: ResourceLimits) {
        if self.limits != limits {
            self.close();
            self.limits = limits;
            self.viewport_revision += 1;
        }
    }
    pub(crate) fn set_layer_budget(&mut self, budget: clicksync_chart::gpu::LayerBudget) {
        assert!(
            self.renderer.is_none(),
            "attach the workspace budget before rendering"
        );
        self.layer_budget = Some(budget);
    }
    pub(crate) fn set_layer_limit(&mut self, bytes: usize) {
        if self.limits.layer_bytes != bytes {
            self.limits.layer_bytes = bytes;
            self.capacity_blocked = None;
            self.report.error = None;
            if self.surface_target.is_some_and(|(width, height, _)| {
                (width as usize)
                    .saturating_mul(height as usize)
                    .saturating_mul(8)
                    > bytes
            }) {
                // Re-admit a formerly displayed size when a tighter quota can
                // no longer hold its required pair of targets.
                self.viewport_revision += 1;
            }
            if let Some(renderer) = &mut self.renderer {
                renderer.set_layer_limit(bytes);
            }
        }
    }
    pub(crate) fn set_resize_preview(&mut self, preview: bool) {
        self.resize_preview = preview;
        if preview {
            self.drag_end();
            self.clear_hover();
        }
    }
    pub(crate) fn allocated_layer_bytes(&self) -> usize {
        self.renderer
            .as_ref()
            .map_or(0, |renderer| renderer.report().layer_bytes)
    }
    pub(crate) fn layer_bytes_for_bounds(&self, outer: Bounds<Pixels>, scale: f32) -> usize {
        let right = if self.result.request.kind == clicksync_chart::gpu::PlotKind::Histogram {
            44.0
        } else {
            8.0
        };
        let width = ((f32::from(outer.size.width) - self.axis_gutter.max(48.0) - right).max(1.0)
            * scale)
            .round() as usize;
        let height = ((f32::from(outer.size.height) - 38.0).max(1.0) * scale).round() as usize;
        width.saturating_mul(height).saturating_mul(4)
    }
    /// Retire pixels only. An unfinished hidden generation requires a cold
    /// renderer retirement; completed renderers keep their resident geometry.
    pub(crate) fn release_pixels(&mut self) {
        if self.renderer.as_ref().is_some_and(Renderer::is_generating) {
            self.close();
            return;
        }
        self.displayed = None;
        self.pending_presentation = None;
        self.capacity_blocked = None;
        if let Some(renderer) = &mut self.renderer {
            renderer.release_displayed_layer();
        }
    }
    pub fn set_theme(&mut self, dark: bool, english: bool) {
        let initial = !self.workspace_style;
        if !self.workspace_style || self.dark != dark {
            self.viewport_revision += 1;
        }
        if !self.workspace_style
            && !self.fixed
            && let Ok(viewport) = self
                .result
                .workspace_viewport(self.result.datasets[self.dataset].device_key)
        {
            self.viewport = viewport;
            self.trajectory_base = None;
        }
        self.workspace_style = true;
        if initial && !self.fixed {
            self.view_preset = self.default_view_preset();
        }
        self.dark = dark;
        self.english = english;
    }
    pub fn enable_trajectory(&mut self) {
        self.trajectory = self.result.request.kind == clicksync_chart::gpu::PlotKind::Trajectory;
    }
    pub(crate) fn start_trajectory(&mut self, viewport: Viewport) -> Result<(), String> {
        let required = self.result.workspace_viewport(self.dataset_key())?;
        self.set_viewport(stable_trajectory(viewport, required), false);
        Ok(())
    }
    pub fn fit_trajectory(&mut self) {
        self.drag_end();
        self.clear_linked_value_reveal();
        let key = self.result.datasets[self.dataset].device_key;
        let fitted = if self.workspace_style {
            self.result.full_workspace_viewport(key)
        } else {
            self.result.viewport(key)
        };
        if let Ok(viewport) = fitted {
            self.set_viewport(viewport, true);
            self.view_preset = Some(ViewPreset::Global);
            self.time_context = false;
        }
    }
    pub(crate) fn fit_focus(&mut self) {
        self.drag_end();
        self.clear_linked_value_reveal();
        if !self.result.request.supports_focus() {
            self.fit_trajectory();
            return;
        }
        if self.view_preset == Some(ViewPreset::Focus)
            && self
                .focus_cache
                .is_some_and(|(_, fitted)| fitted.viewport == self.viewport)
        {
            return;
        }
        if let Ok(window) = self.result.focus_time_window(
            self.dataset_key(),
            self.time_context.then_some(self.viewport),
        ) {
            self.fit_focus_window(window);
        }
    }

    fn fit_focus_window(&mut self, window: TimeWindow) {
        self.clear_linked_value_reveal();
        let fitted = self
            .focus_cache
            .filter(|(cached, _)| *cached == window)
            .map(|(_, fitted)| fitted)
            .or_else(|| {
                self.result
                    .focus_window_viewport(self.dataset_key(), window)
                    .ok()
            });
        if let Some(fitted) = fitted {
            self.set_viewport(fitted.viewport, true);
            self.view_preset = Some(ViewPreset::Focus);
            self.time_context = true;
            self.focus_empty = !fitted.has_data;
            self.focus_cache = Some((window, fitted));
        }
    }
    fn fit_trajectory_aspect(&mut self, aspect: f64) {
        // Keep the data/user viewport separate from padding added for the
        // current plot aspect, so alternating sizes cannot compound it.
        let base = *self.trajectory_base.get_or_insert(self.viewport);
        let next = equal_scale(base, aspect);
        if self.viewport != next {
            self.viewport = next;
            self.viewport_revision += 1;
        }
    }
    pub fn select_dataset(&mut self, index: usize) -> Result<(), String> {
        if index >= self.result.datasets.len() {
            return Err("unknown chart dataset".into());
        }
        self.dataset = index;
        self.linked_values.clear();
        self.value_axis = value_axis::Stability::default();
        self.overlay = index > 0;
        self.viewport = self
            .result
            .viewport(self.result.datasets[index].device_key)?;
        self.trajectory_base = None;
        self.view_preset = None;
        self.viewport_revision += 1;
        Ok(())
    }
    pub fn viewport(&self) -> Viewport {
        self.linked_values.viewport(self.viewport)
    }

    fn default_view_preset(&self) -> Option<ViewPreset> {
        if !self.workspace_style {
            return None;
        }
        if !self.is_time_plot() || self.result.request.global_polling_rate_view() {
            Some(ViewPreset::Global)
        } else if matches!(self.result.request.view, ViewMode::Follow { .. }) {
            Some(ViewPreset::Follow)
        } else {
            None
        }
    }

    pub(crate) fn view_preset(&self) -> Option<ViewPreset> {
        self.view_preset
    }

    pub(crate) fn saved_viewport(&self) -> SavedViewport {
        SavedViewport {
            viewport: self.viewport,
            preset: self.view_preset,
            fixed: self.fixed,
            time_context: self.time_context,
        }
    }

    pub(crate) fn restore_viewport(&mut self, saved: SavedViewport) {
        // Saved viewports contain user intent, not facts about an older result.
        // The no-op path is used every frame by overlays; it must stay query-free.
        let focus_empty = saved.preset == Some(ViewPreset::Focus)
            && if self.view_preset == Some(ViewPreset::Focus)
                && TimeWindow::from(self.viewport) == TimeWindow::from(saved.viewport)
            {
                self.focus_empty
            } else {
                !self.time_window_has_data(saved.viewport.into())
            };
        self.set_viewport(saved.viewport, saved.fixed);
        self.view_preset = saved.preset;
        self.time_context = saved.has_time_context();
        self.focus_empty = focus_empty;
    }

    pub(crate) fn sync_overlay_viewport(&mut self, primary: &Self) {
        let previous = self.viewport();
        let revision = self.viewport_revision;
        self.restore_viewport(primary.saved_viewport());
        // One panel has one displayed value axis, even when the selected report belongs to B.
        self.linked_values.inherit(&primary.linked_values);
        if self.viewport_revision == revision && self.viewport() != previous {
            self.viewport_revision += 1;
        }
    }

    fn time_window_has_data(&self, window: TimeWindow) -> bool {
        self.result.datasets.iter().any(|dataset| {
            dataset
                .hit_index
                .time_bounds(dataset.plot_origin, Some((window.start, window.width)))
                .is_some()
        })
    }

    pub(crate) fn focus_window_empty(&self) -> bool {
        self.focus_empty
    }

    pub(crate) fn is_time_plot(&self) -> bool {
        !matches!(
            self.result.request.kind,
            clicksync_chart::gpu::PlotKind::Trajectory | clicksync_chart::gpu::PlotKind::Histogram
        )
    }

    pub(crate) fn shares_time_input(&self, source: &Self) -> bool {
        if !self.is_time_plot() || !source.is_time_plot() {
            return false;
        }
        let current = &self.result.request;
        let source = &source.result.request;
        current.source_version == source.source_version
            && current.prefix.generation == source.prefix.generation
            && current.prefix.received_sequence == source.prefix.received_sequence
            && current.parameters.time_basis == source.parameters.time_basis
            && current
                .analysis
                .as_ref()
                .and_then(|analysis| analysis.range)
                == source.analysis.as_ref().and_then(|analysis| analysis.range)
    }

    pub(crate) fn sync_time_view(&mut self, source: Viewport) {
        if self.is_time_plot() {
            let mut next = self.viewport;
            next.origin.x = shift_view(next.origin.x, source.origin.x.relative_to(next.origin.x));
            next.width = source.width;
            if next != self.viewport {
                self.set_viewport(next, true);
            }
        }
    }

    pub(crate) fn sync_time_preset(&mut self, source: SavedViewport) {
        if !self.is_time_plot() {
            return;
        }
        match source.preset {
            Some(ViewPreset::Focus) => self.fit_focus_window(source.viewport.into()),
            Some(ViewPreset::Global) => {
                self.fit_trajectory();
                let mut next = self.viewport;
                next.origin.x = source.viewport.origin.x;
                next.width = source.viewport.width;
                self.set_viewport(next, true);
                self.view_preset = Some(ViewPreset::Global);
                self.time_context = false;
            }
            _ => self.sync_time_view(source.viewport),
        }
    }

    pub(crate) fn reveal_linked_time(&mut self) -> bool {
        if !self.is_time_plot() || self.is_dragging() {
            return false;
        }
        let Some((request, points, _)) = &self.linked else {
            return false;
        };
        if self.displayed_request_id() != Some(*request) {
            return false;
        }
        let Some(point) = points.first() else {
            return false;
        };
        self.reveal_time(point.x)
    }

    pub(crate) fn reveal_linked_values(&mut self, points: &[clicksync_chart::Point]) -> bool {
        if !self.is_time_plot() || self.is_dragging() {
            return false;
        }
        let pixels = f64::from(f32::from(self.bounds.size.height));
        let changed = self.linked_values.reveal(self.viewport, pixels, points);
        if changed {
            self.viewport_revision += 1;
        }
        changed
    }

    pub(crate) fn pending_linked_value_settle(&self) -> bool {
        self.linked_values.pending()
    }

    pub(crate) fn settle_linked_values(&mut self) -> bool {
        let changed = self.linked_values.settle(self.viewport);
        if changed {
            self.viewport_revision += 1;
        }
        changed
    }

    pub(crate) fn clear_linked_value_reveal(&mut self) -> bool {
        if !self.linked_values.clear() {
            return false;
        }
        self.viewport_revision += 1;
        true
    }

    fn reveal_time(&mut self, time: clicksync_chart::Coordinate) -> bool {
        let offset = time.relative_to(self.viewport.origin.x);
        if !offset.is_finite() || (0.0..=self.viewport.width).contains(&offset) {
            return false;
        }
        let margin = self.viewport.width * 0.08;
        let shift = if offset < margin {
            offset - self.viewport.width * 0.25
        } else if offset > self.viewport.width - margin {
            offset - self.viewport.width * 0.75
        } else {
            return false;
        };
        let mut next = self.viewport;
        next.origin.x = shift_view(next.origin.x, shift);
        self.set_viewport(next, true);
        true
    }
    pub fn dataset_key(&self) -> u32 {
        self.result.datasets[self.dataset].device_key
    }
    pub fn set_overlay(&mut self, overlay: bool) {
        self.overlay = overlay;
        if !overlay {
            self.overlay_viewport = None;
        }
    }
    pub(crate) fn set_overlay_viewport(&mut self, viewport: Option<Viewport>) {
        self.overlay_viewport = viewport;
    }
    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn bounds_for_trial(&self) -> Bounds<Pixels> {
        self.bounds
    }
    pub fn set_viewport(&mut self, viewport: Viewport, fixed: bool) {
        self.value_axis = value_axis::Stability::default();
        if viewport.origin.y != self.viewport.origin.y || viewport.height != self.viewport.height {
            self.linked_values.clear();
        }
        if !fixed {
            self.time_context = false;
        } else if self.is_time_plot()
            && (viewport.origin.x != self.viewport.origin.x
                || viewport.width != self.viewport.width)
        {
            self.time_context = true;
        }
        self.focus_empty = false;
        self.view_preset = if fixed {
            None
        } else {
            self.default_view_preset()
        };
        if self.viewport != viewport || self.fixed != fixed {
            self.viewport = viewport;
            self.trajectory_base = None;
            self.fixed = fixed;
            self.viewport_revision += 1;
        }
    }
    pub fn displayed_request_id(&self) -> Option<u64> {
        self.displayed.as_ref().map(|p| p.result.request.id)
    }
    pub fn presented_result(&self) -> Option<Arc<ChartResult>> {
        self.displayed.as_ref().map(|p| p.result.clone())
    }
    pub fn presented_viewport(&self) -> Option<Viewport> {
        self.displayed.as_ref().map(|p| self.paint_viewport(p))
    }
    pub(crate) fn visible_gap_statistics(&self) -> Option<crate::chart::gaps::GapStatistics> {
        let presentation = self.displayed.as_ref()?;
        if presentation.result.request.kind == clicksync_chart::gpu::PlotKind::Trajectory {
            return None;
        }
        let index = presentation.result.datasets[self.dataset].gaps.as_ref()?;
        let viewport = self.paint_viewport(presentation);
        let start = viewport.origin.x.value();
        Some(index.query(start, start + viewport.width))
    }
    fn paint_viewport(&self, presentation: &Presentation) -> Viewport {
        if let Some(viewport) = self.overlay_viewport.filter(|_| self.overlay) {
            viewport
        } else if (self.fixed || self.resize_preview || self.linked_values.active())
            && presentation.result.request.parameters.time_basis
                == self.result.request.parameters.time_basis
        {
            self.viewport()
        } else {
            presentation.layer.version.spec.viewport
        }
    }
    pub fn hit(&self) -> Option<(Arc<ChartResult>, u32, usize)> {
        Some((
            self.displayed.as_ref()?.result.clone(),
            self.displayed.as_ref()?.result.datasets[self.dataset].device_key,
            self.hover?.0,
        ))
    }
    pub fn histogram_hit(
        &self,
    ) -> Option<(
        Arc<ChartResult>,
        u32,
        clicksync_chart::analysis::histogram::HistogramBin,
    )> {
        Some((
            self.displayed.as_ref()?.result.clone(),
            self.displayed.as_ref()?.result.datasets[self.dataset].device_key,
            self.histogram_hover?,
        ))
    }
    pub fn set_dataset_link(
        &mut self,
        request: u64,
        key: u32,
        mut points: Vec<clicksync_chart::Point>,
        source_index: Option<usize>,
    ) {
        if let Some(presentation) = &self.displayed
            && presentation.result.request.id == request
            && presentation.result.datasets[self.dataset].device_key == key
        {
            let result = &presentation.result;
            if result.request.kind == clicksync_chart::gpu::PlotKind::Histogram
                && result.datasets.len() > 1
            {
                let count = result.datasets.len();
                let bins = &result.datasets[self.dataset].histogram;
                for point in &mut points {
                    if let Some(bin) = crate::chart::histogram_bin(bins, point.x.value())
                        .and_then(|index| bins.get(index))
                    {
                        let (center, _) = trajectory_hover::grouped_bin(*bin, self.dataset, count);
                        point.x = clicksync_chart::Coordinate::Scalar(center);
                    }
                }
            }
            self.linked = Some((request, points, source_index));
        }
    }
    pub fn clear_link(&mut self) {
        self.linked = None;
    }
    pub(crate) fn clear_hover(&mut self) {
        self.hover = None;
        self.histogram_hover = None;
        self.inspection.gap_hover = false;
        self.inspection.card = None;
    }
    pub fn ready(&self) -> bool {
        // A group shares the GPU request ID, not each view's local revision.
        self.displayed.as_ref().is_some_and(|p| {
            p.viewport_revision == self.viewport_revision
                && self.frozen_presentation_current(&p.result)
                && self.surface_target
                    == Some((
                        p.layer.version.spec.width,
                        p.layer.version.spec.height,
                        p.layer.version.spec.device_epoch,
                    ))
        })
    }
    fn frozen_presentation_current(&self, presented: &ChartResult) -> bool {
        self.result.request.prefix.phase == crate::backend::CapturePhase::Collecting
            || (presented.publication_version() == self.result.publication_version()
                && presented.request.prefix.phase == self.result.request.prefix.phase)
    }
    pub(crate) fn needs_presentation(&self, grouped: bool) -> bool {
        !self.resize_preview
            && (!self.ready()
                || (grouped && self.displayed_request_id() != Some(self.result.request.id)))
    }
    pub(crate) fn capacity_blocked(&self) -> bool {
        self.capacity_blocked.is_some()
    }
    pub fn can_overlay(&self, primary: &Self) -> bool {
        match (&self.displayed, &primary.displayed) {
            (Some(a), Some(b)) => {
                a.result.publication_version() == b.result.publication_version()
                    && a.result.request.source_version == b.result.request.source_version
                    && self.paint_viewport(a) == primary.paint_viewport(b)
                    && a.layer.version.spec.y_down == b.layer.version.spec.y_down
                    && a.layer.version.spec.width == b.layer.version.spec.width
                    && a.layer.version.spec.height == b.layer.version.spec.height
                    && a.layer.version.spec.device_epoch == b.layer.version.spec.device_epoch
            }
            _ => false,
        }
    }

    pub(crate) fn group_target(&self) -> Option<(Arc<ChartResult>, Viewport, u64)> {
        let (result, spec) = self
            .pending_presentation
            .as_ref()
            .map(|p| (&p.result, &p.layer.version.spec))
            .or_else(|| {
                self.generation
                    .as_ref()
                    .map(|(result, spec, _)| (result, spec))
            })?;
        result
            .eligible_for(&self.result.request)
            .then(|| (result.clone(), spec.viewport, spec.request_id))
    }

    pub(crate) fn group_ready(&self, primary: &Self) -> bool {
        let candidate = self
            .pending_presentation
            .as_ref()
            .or(self.displayed.as_ref());
        let other = primary
            .pending_presentation
            .as_ref()
            .or(primary.displayed.as_ref());
        candidate.zip(other).is_some_and(|(a, b)| {
            a.result.publication_version() == b.result.publication_version()
                && a.result.request.source_version == b.result.request.source_version
                && a.layer.version.spec.viewport == b.layer.version.spec.viewport
                && a.layer.version.spec.width == b.layer.version.spec.width
                && a.layer.version.spec.height == b.layer.version.spec.height
                && a.layer.version.spec.device_epoch == b.layer.version.spec.device_epoch
                && a.layer.version.spec.y_down == b.layer.version.spec.y_down
                && a.result.eligible_for(&self.result.request)
        })
    }

    pub(crate) fn present_group(&mut self) {
        if let Some(presentation) = self.pending_presentation.take() {
            if self
                .displayed
                .as_ref()
                .is_none_or(|p| p.result.request.id != presentation.result.request.id)
            {
                self.clear_hover();
            }
            self.displayed = Some(presentation);
        }
    }

    pub fn drag_start(&mut self, position: Point<Pixels>) {
        self.click_or_pan = false;
        let axes = self.interaction_axes(position);
        if axes != [false, false] {
            self.linked_values.cancel_settle();
            self.drag = Some((position, self.viewport(), axes));
        }
    }
    pub(crate) fn inspection_press(&mut self, position: Point<Pixels>, on_card: bool) {
        if on_card {
            // A short pane can place part of the card over the axes. Its surface still pans the plot.
            self.linked_values.cancel_settle();
            self.drag = Some((position, self.viewport(), [true, true]));
            self.click_or_pan = true;
        } else {
            self.drag_start(position);
            self.click_or_pan = self.bounds.contains(&position) && self.drag.is_some();
        }
    }
    pub(crate) fn within_click_slop(start: Point<Pixels>, position: Point<Pixels>) -> bool {
        f32::from(position.x - start.x).hypot(f32::from(position.y - start.y)) <= 4.0
    }
    pub(crate) fn inspection_click_origin(&self, position: Point<Pixels>) -> Option<Point<Pixels>> {
        let (start, _, _) = self.drag?;
        (self.click_or_pan && Self::within_click_slop(start, position)).then_some(start)
    }
    pub fn drag_end(&mut self) {
        self.drag = None;
        self.click_or_pan = false;
    }
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }
    fn interaction_axes(&self, position: Point<Pixels>) -> [bool; 2] {
        let x = position.x >= self.bounds.left() && position.x <= self.bounds.right();
        let y = position.y >= self.bounds.top() && position.y <= self.bounds.bottom();
        if x && y {
            [true, true]
        } else if x
            && position.y > self.bounds.bottom()
            && position.y <= self.bounds.bottom() + px(28.0)
        {
            [true, false]
        } else if y
            && position.x < self.bounds.left()
            && position.x >= px(self.report.outer_bounds[0])
        {
            [false, true]
        } else {
            [false, false]
        }
    }

    pub(crate) fn move_group_pointer(
        views: &[Rc<RefCell<Self>>],
        position: Point<Pixels>,
    ) -> Option<(Rc<RefCell<Self>>, bool)> {
        let primary = views.first()?;
        if views.len() == 1 || primary.borrow().is_dragging() {
            let changed = primary.borrow_mut().move_pointer(position);
            return Some((primary.clone(), changed));
        }
        let mut selected = 0;
        let mut nearest = f64::INFINITY;
        let mut prefer_gap = false;
        let mut hover = None;
        let mut histogram_hover = None;
        let mut gap_hover = false;
        for (index, view) in views.iter().enumerate() {
            if index > 0 && !view.borrow().can_overlay(&primary.borrow()) {
                continue;
            }
            let mut view = view.borrow_mut();
            let previous = (view.hover, view.histogram_hover, view.inspection.gap_hover);
            let (_, gap_distance) = view.move_pointer_target(position);
            let on_gap = gap_distance.is_some();
            if let Some(distance) = gap_distance.or_else(|| view.hover_distance(position))
                && ((on_gap && !prefer_gap) || (on_gap == prefer_gap && distance < nearest))
            {
                selected = index;
                nearest = distance;
                prefer_gap = on_gap;
                hover = view.hover;
                histogram_hover = view.histogram_hover;
                gap_hover = view.inspection.gap_hover;
            }
            // Query every visible layer once, but commit only the winning hover.
            (view.hover, view.histogram_hover, view.inspection.gap_hover) = previous;
        }
        let mut changed = false;
        for (index, view) in views.iter().enumerate() {
            let mut view = view.borrow_mut();
            let next = if index == selected {
                (hover, histogram_hover, gap_hover)
            } else {
                (None, None, false)
            };
            changed |= (view.hover, view.histogram_hover, view.inspection.gap_hover) != next;
            (view.hover, view.histogram_hover, view.inspection.gap_hover) = next;
        }
        Some((views[selected].clone(), changed))
    }

    fn hover_distance(&self, position: Point<Pixels>) -> Option<f64> {
        let presentation = self.displayed.as_ref()?;
        let viewport = self.paint_viewport(presentation);
        let spec = &presentation.layer.version.spec;
        let x = f64::from(f32::from(position.x - self.bounds.origin.x));
        let y = f64::from(f32::from(position.y - self.bounds.origin.y));
        let width = f64::from(f32::from(self.bounds.size.width));
        let height = f64::from(f32::from(self.bounds.size.height));
        if let Some(bin) = self.histogram_hover {
            // The horizontal slot identifies the device even above a short bar.
            let [left, right] = clicksync_chart::gpu::histogram_bar_bounds(
                bin,
                self.dataset,
                presentation.result.datasets.len(),
            );
            let at = viewport.origin.x.value() + x / width * viewport.width;
            let dx = (at - at.clamp(left, right)) / viewport.width * width;
            return Some(dx * dx);
        }
        let (_, value) = self.hover?;
        let dx = value.x.relative_to(viewport.origin.x) / viewport.width * width - x;
        let dy =
            spec.y_fraction(value.y.relative_to(viewport.origin.y) / viewport.height) * height - y;
        Some(dx * dx + dy * dy)
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn pointer_diagnostic(&mut self, position: Point<Pixels>) -> serde_json::Value {
        let saved = (self.hover, self.histogram_hover, self.inspection.gap_hover, self.report.hit_queries);
        self.move_pointer(position);
        let diagnostic = serde_json::json!({
            "dataset": self.dataset_key(), "distance_squared": self.hover_distance(position),
            "viewport": format!("{:?}", self.presented_viewport()),
            "bounds": self.report.logical_bounds,
            "request": self.displayed_request_id(), "ready": self.ready(),
        });
        (self.hover, self.histogram_hover, self.inspection.gap_hover, self.report.hit_queries) = saved;
        diagnostic
    }

    pub fn move_pointer(&mut self, position: Point<Pixels>) -> bool {
        self.move_pointer_target(position).0
    }

    fn move_pointer_target(&mut self, position: Point<Pixels>) -> (bool, Option<f64>) {
        if let Some((start, viewport, axes)) = self.drag {
            if self.inspection_click_origin(position).is_some() {
                return (false, None);
            }
            self.click_or_pan = false;
            let dx = if axes[0] {
                f32::from(position.x - start.x)
            } else {
                0.0
            };
            let dy = if axes[1] {
                f32::from(position.y - start.y)
            } else {
                0.0
            };
            // Derive from the press viewport; per-event integer rounding loses slow drags.
            let previous = self.viewport;
            self.pan_from(viewport, dx, dy);
            if !self.has_inspection() {
                self.clear_hover();
            }
            return (self.viewport != previous, None);
        }
        let old_hover = self.hover;
        let old_histogram = self.histogram_hover;
        let old_gap = std::mem::take(&mut self.inspection.gap_hover);
        let mut gap_distance = None;
        if self.bounds.contains(&position)
            && let Some(presentation) = &self.displayed
        {
            let dataset = &presentation.result.datasets[self.dataset];
            let viewport = self.paint_viewport(presentation);
            let x = f32::from(position.x - self.bounds.origin.x) as f64
                / f32::from(self.bounds.size.width) as f64;
            let y = presentation.layer.version.spec.y_fraction(
                f32::from(position.y - self.bounds.origin.y) as f64
                    / f32::from(self.bounds.size.height) as f64,
            );
            if presentation.result.request.kind == clicksync_chart::gpu::PlotKind::Histogram {
                let value = viewport.origin.x.value() + x * viewport.width;
                self.histogram_hover = crate::chart::histogram_bin(&dataset.histogram, value)
                    .and_then(|index| dataset.histogram.get(index))
                    .copied()
                    .filter(|bin| bin.count > 0);
                self.hover = None;
            } else {
                self.histogram_hover = None;
                let cursor = [x * viewport.width, y * viewport.height];
                let scale = [
                    f32::from(self.bounds.size.width) as f64 / viewport.width,
                    f32::from(self.bounds.size.height) as f64 / viewport.height,
                ];
                self.hover = if let Some(hit) = self.trajectory_gap_hit(position) {
                    self.inspection.gap_hover = true;
                    gap_distance = Some(hit.distance_squared);
                    Some(hit.report)
                } else {
                    dataset.hit_index
                        .nearest(viewport.origin, cursor, scale)
                        .map(|sample| (sample.source_index, sample.point))
                };
            }
            if self.hover.is_some() || self.histogram_hover.is_some() {
                self.report.hit_queries += 1;
            }
        } else {
            self.hover = None;
            self.histogram_hover = None;
        }
        (
            self.hover != old_hover || self.histogram_hover != old_histogram || self.inspection.gap_hover != old_gap,
            gap_distance,
        )
    }

    pub fn pan(&mut self, dx: f32, dy: f32) {
        self.pan_from(self.viewport(), dx, dy);
    }

    fn pan_from(&mut self, mut viewport: Viewport, dx: f32, dy: f32) {
        if dy == 0.0 && self.linked_values.active() {
            // Moving only in time must not turn the temporarily revealed Y axis into a user fit.
            viewport.origin.y = self.viewport.origin.y;
            viewport.height = self.viewport.height;
        }
        let width = f32::from(self.bounds.size.width).max(1.0);
        let height = f32::from(self.bounds.size.height).max(1.0);
        viewport.origin.x = shift_view(
            viewport.origin.x,
            -(dx as f64) * viewport.width / width as f64,
        );
        viewport.origin.y = shift_view(
            viewport.origin.y,
            if self
                .displayed
                .as_ref()
                .map_or(self.trajectory, |p| p.layer.version.spec.y_down)
            {
                -(dy as f64) * viewport.height / height as f64
            } else {
                dy as f64 * viewport.height / height as f64
            },
        );
        if self.viewport != viewport {
            self.linked_values.cancel_settle();
            self.set_viewport(viewport, true);
            self.report.pan_events += 1;
        }
    }

    pub fn zoom(&mut self, factor: f64) {
        self.zoom_at(factor, self.bounds.center(), false, false);
    }

    pub(crate) fn scroll_zoom(&mut self, event: &gpui::ScrollWheelEvent) {
        let delta = event.delta.pixel_delta(px(16.0));
        // Windows routes Shift+wheel and horizontal wheels through the X component.
        let distance = if delta.y != px(0.0) { delta.y } else { delta.x };
        self.zoom_at(
            (-f32::from(distance) as f64 * 0.002).exp(),
            event.position,
            event.modifiers.shift,
            event.modifiers.control,
        );
    }

    pub fn zoom_at(
        &mut self,
        factor: f64,
        position: Point<Pixels>,
        shift_key: bool,
        control: bool,
    ) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let mut axes = self.interaction_axes(position);
        if axes == [false, false] {
            return;
        }
        self.drag_end();
        let factor = factor.clamp(0.1, 10.0);
        if !self.inspection.mode.is_locked() {
            self.clear_hover();
        }
        if self.trajectory {
            axes = [true, true];
        } else if shift_key != control {
            axes = [shift_key, control];
        } else if axes == [true, true] && !shift_key && self.is_time_plot() {
            // A time zoom never silently switches to a different physical quantity.
            axes = [true, false];
        }
        let base = if axes[1] { self.viewport() } else { self.viewport };
        let mut width = base.width;
        let mut height = base.height;
        if axes[0] {
            let min_width = if self.result.request.kind == clicksync_chart::gpu::PlotKind::Histogram {
                self.result.datasets.iter().find_map(|d| d.histogram_layout)
                    .map_or(0.0001, |layout| layout.width.min(0.0001))
            } else {
                0.0001
            };
            width = (width * factor).clamp(min_width, 1e15);
        }
        if axes[1] {
            height = (height * factor).clamp(0.0001, 1e15);
        }
        if self.trajectory {
            let ratio = (width / base.width).max(height / base.height);
            width = base.width * ratio;
            height = base.height * ratio;
        }
        if width == base.width && height == base.height {
            return;
        }
        let x = (f64::from(f32::from(position.x - self.bounds.left()))
            / f64::from(f32::from(self.bounds.size.width)).max(1.0))
        .clamp(0.0, 1.0);
        let mut y = (f64::from(f32::from(position.y - self.bounds.top()))
            / f64::from(f32::from(self.bounds.size.height)).max(1.0))
        .clamp(0.0, 1.0);
        if !self.trajectory {
            y = 1.0 - y;
        }
        self.time_context |= self.is_time_plot() && width != self.viewport.width;
        self.focus_empty = false;
        if axes[1] {
            self.linked_values.clear();
        } else {
            self.linked_values.cancel_settle();
        }
        self.viewport.origin.x = shift_view(base.origin.x, (base.width - width) * x);
        self.viewport.origin.y = shift_view(base.origin.y, (base.height - height) * y);
        self.viewport.width = width;
        self.viewport.height = height;
        self.trajectory_base = None;
        self.viewport_revision += 1;
        self.fixed = true;
        self.view_preset = None;
        self.report.zoom_events += 1;
    }

    pub fn prepaint(&mut self, outer: Bounds<Pixels>, window: &Window) {
        self.prepare(outer, window, None, false);
    }

    pub(crate) fn prepaint_group(
        &mut self,
        outer: Bounds<Pixels>,
        window: &Window,
        target: Option<(Arc<ChartResult>, Viewport, u64)>,
    ) {
        self.prepare(outer, window, target, true);
    }

    fn prepare(
        &mut self,
        outer: Bounds<Pixels>,
        window: &Window,
        target: Option<(Arc<ChartResult>, Viewport, u64)>,
        grouped: bool,
    ) {
        self.report.outer_bounds = [
            f32::from(outer.origin.x),
            f32::from(outer.origin.y),
            f32::from(outer.size.width),
            f32::from(outer.size.height),
        ];
        let (left, top, right, bottom) = if self.workspace_style {
            let unit = crate::chart::labels::Unit::axes(
                &self.result.request.parameters,
                self.result.request.kind,
            )[1];
            let label_width = self
                .axes
                .gutter(unit, self.viewport(), f32::from(outer.size.height));
            // Streaming tick labels must not shrink/grow the render target on
            // alternate frames. Reserve the widest label seen for these axes.
            let gutter = self.axis_gutter.max(label_width.clamp(48.0, 156.0));
            if !self.linked_values.active() {
                self.axis_gutter = gutter;
            }
            (
                gutter,
                10.0,
                if self.result.request.kind == clicksync_chart::gpu::PlotKind::Histogram {
                    44.0
                } else {
                    8.0
                },
                28.0,
            )
        } else {
            (60.0, 24.0, 20.0, 40.0)
        };
        self.bounds = Bounds {
            origin: outer.origin + point(px(left), px(top)),
            size: size(
                (outer.size.width - px(left + right)).max(px(1.0)),
                (outer.size.height - px(top + bottom)).max(px(1.0)),
            ),
        };
        if self.workspace_style {
            // Match the native texture's physical extent and avoid resampling a
            // settled layer at fractional device pixels. Hit testing and axes
            // use these same bounds; interactive viewport transforms stay smooth.
            self.bounds = pixel_aligned_plot(self.bounds, window.scale_factor());
        }
        self.report.logical_bounds = [
            f32::from(self.bounds.origin.x),
            f32::from(self.bounds.origin.y),
            f32::from(self.bounds.size.width),
            f32::from(self.bounds.size.height),
        ];
        // Overlays inherit the primary's fitted viewport; fitting twice can drift by an ULP.
        if self.trajectory && !(grouped && self.overlay) {
            let aspect = f32::from(self.bounds.size.width) as f64
                / f32::from(self.bounds.size.height).max(1.0) as f64;
            self.fit_trajectory_aspect(aspect);
        }
        if self.resize_preview {
            return;
        }
        let scale = window.scale_factor();
        let width = (f32::from(self.bounds.size.width) * scale).round() as u32;
        let height = (f32::from(self.bounds.size.height) * scale).round() as u32;
        let (desired_result, desired_viewport, desired_revision) =
            target.unwrap_or_else(|| (self.result.clone(), self.viewport(), self.viewport_revision));
        let answer = window.with_windows_graphics(|graphics| {
            self.surface_target = Some((width, height, graphics.device_epoch));
            if self
                .renderer
                .as_ref()
                .is_none_or(|r| r.epoch() != graphics.device_epoch)
            {
                if self.renderer.is_some() {
                    self.report.device_rebuilds += 1;
                }
                self.displayed = None;
                self.pending_presentation = None;
                self.generation = None;
                self.generation_display = None;
                self.generation_started = None;
                self.renderer = Some(if let Some(budget) = &self.layer_budget {
                    Renderer::with_layer_budget(graphics.device.clone(), graphics.device_epoch,
                        self.limits.clone(), budget.clone())?
                } else {
                    Renderer::new(graphics.device.clone(), graphics.device_epoch, self.limits.clone())?
                });
            }
            let renderer = self.renderer.as_mut().unwrap();
            let capacity_key = (width, height, graphics.device_epoch);
            if self.capacity_blocked == Some(capacity_key) {
                return Ok(());
            }
            self.capacity_blocked = None;
            self.report.error = None;
            let mut spec = RenderSpec::new(desired_viewport, width, height, graphics.device_epoch);
            spec.y_down = self.trajectory;
            spec.request_id = desired_revision;
            spec.radius = if self.workspace_style {
                if self.trajectory { 1.5 } else { 1.35 }
            } else {
                2.0
            } * scale;
            spec.line_width = if self.workspace_style { 1.0 } else { 1.5 } * scale;
            if self.workspace_style {
                spec.color = plot_color(self.dark, self.dataset, desired_result.request.kind);
                let auxiliary = crate::ui::design::Palette::for_theme(self.dark).chart_line;
                spec.auxiliary_color = [
                    (auxiliary >> 16) as f32 / 255.0,
                    ((auxiliary >> 8) & 255) as f32 / 255.0,
                    (auxiliary & 255) as f32 / 255.0,
                ];
                spec.style_version = 1;
            } else if self.overlay {
                spec.color = [0.9, 0.3, 0.15, 0.85];
            }
            if self.pending_presentation.as_ref().is_some_and(|p| {
                !p.result.eligible_for(&desired_result.request)
                    || !same_surface(&p.layer.version.spec, &spec)
            }) {
                self.pending_presentation = None;
            }
            let records = desired_result.datasets[self.dataset].scene.state.processed_end;
            if records > 100_000 {
                if self.generation_started.is_some_and(|t| t.elapsed() >= std::time::Duration::from_millis(32)) {
                    self.slow_observations = self.slow_observations.saturating_add(1);
                }
                self.last_visible_primitives = self.last_visible_primitives.max(
                    renderer.drawn_instances().saturating_sub(self.generation_draw_start));
            }
            // Primitive pressure is measured against viewport width. Spatial
            // reduction itself still merges only occupied native-pixel cells;
            // a thin dense trajectory must not be treated as a sparse full area.
            let pixels = u64::from(width);
            let use_display = crate::chart::lod::needed(records, self.last_visible_primitives, pixels, self.slow_observations)
                && desired_result.request.kind != clicksync_chart::gpu::PlotKind::Histogram;
            if use_display && self.display_handle.is_none() {
                self.display_handle = self.display_service.as_ref().and_then(|s| s.handle());
            }
            let display = if use_display {
                self.display_handle.as_ref().and_then(|h| h.choose(
                    &desired_result.datasets[self.dataset].scene, self.trajectory, &spec))
            } else {
                if let Some(handle) = &self.display_handle { handle.cancel(); }
                None
            };
            let obsolete_display = self.generation_display.is_some() && self.generation.as_ref()
                .is_some_and(|(result, old, _)| !Arc::ptr_eq(&result.datasets[self.dataset].scene,
                    &desired_result.datasets[self.dataset].scene) || old.viewport != spec.viewport
                    || !same_surface(old,&spec));
            if obsolete_display || (display.is_some() && self.generation.is_some() && self.generation_display.is_none()) {
                renderer.retire_generation(graphics.immediate_context)?;
                self.generation = None;
                self.generation_display = None;
                self.generation_started = None;
                self.report.discarded_layers += 1;
            }
            if let Some(layer) = renderer.tick(graphics.immediate_context)? {
                self.generation_started = None;
                let generation_display = self.generation_display.take();
                let (result, _, viewport_revision) = self
                    .generation
                    .take()
                    .ok_or_else(|| gpui::private::anyhow::anyhow!("missing generation version"))?;
                let valid = result.eligible_for(&desired_result.request)
                    && same_surface(&layer.version.spec, &spec);
                if valid {
                    let surface =
                        WindowsSurface::new(graphics, layer.texture())?.retain(layer.lease());
                    self.report.completed_frames += 1;
                    self.report.processed_end = layer.version.processed_end;
                    self.report.layer_end = layer.version.published_end;
                    self.report.device_epoch = graphics.device_epoch;
                    self.report.width = width;
                    self.report.height = height;
                    self.report.request_id = layer.version.spec.request_id;
                    if !grouped
                        && self
                            .displayed
                            .as_ref()
                            .is_none_or(|p| p.result.request.id != result.request.id)
                    {
                        self.hover = None;
                        self.histogram_hover = None;
                        self.inspection.card = None;
                    }
                    let presentation = Presentation {
                        surface,
                        layer,
                        result,
                        viewport_revision,
                        display: generation_display,
                    };
                    if grouped {
                        self.pending_presentation = Some(presentation);
                    } else {
                        self.displayed = Some(presentation);
                    }
                } else {
                    self.report.discarded_layers += 1;
                }
            }
            let current = self
                .pending_presentation
                .as_ref()
                .or(self.displayed.as_ref())
                .is_some_and(|p| {
                    p.layer.version.spec == spec
                        && (desired_result.request.prefix.phase == crate::backend::CapturePhase::Collecting
                            || (p.result.publication_version() == desired_result.publication_version()
                                && p.result.request.prefix.phase == desired_result.request.prefix.phase))
                        && p.display.as_ref().map(|d| d.serial()) == display.as_ref().map(|d| d.serial())
                        // A group must advance data identity together, even for unchanged pixels.
                        && (!grouped || p.result.request.id == desired_result.request.id)
                });
            let awaiting_display = use_display && display.is_none()
                && self.display_handle.as_ref().is_some_and(|h| !h.failed())
                && self.displayed.as_ref().is_some_and(|p| p.result.eligible_for(&desired_result.request));
            if !renderer.is_generating() && !current && !awaiting_display {
                match renderer.begin(
                    graphics.immediate_context,
                    display.as_ref().map_or_else(|| desired_result.datasets[self.dataset].scene.clone(), |d| d.scene.clone()),
                    spec.clone(),
                ) {
                    Ok(()) => {
                        self.generation_display = display;
                        self.generation_started = Some(std::time::Instant::now());
                        self.generation_draw_start = renderer.drawn_instances();
                        self.generation =
                            Some((desired_result.clone(), spec.clone(), self.viewport_revision));
                        // Submit the next layer in the same frame that publishes the previous one.
                        // A fresh generation cannot complete until a subsequent nonblocking poll.
                        let completed = renderer.tick(graphics.immediate_context)?;
                        debug_assert!(completed.is_none());
                    }
                    Err(GpuError::ResourceBusy) => {}
                    Err(GpuError::LayerCapacity) => {
                        let bytes = width as usize * height as usize * 4;
                        if bytes.checked_mul(2).is_some_and(|pair| pair <= self.limits.layer_bytes)
                            && self.displayed.is_some()
                        {
                            // Publish a surface-free transition before retrying a
                            // resize whose old compositor lease occupies the quota.
                            self.displayed = None;
                            self.pending_presentation = None;
                            renderer.release_displayed_layer();
                            window.request_animation_frame();
                            return Ok(());
                        }
                        self.capacity_blocked = Some(capacity_key);
                        self.report.error = Some(
                            if self.english {
                                "Chart size exceeds the layer budget. Reduce the window size or comparison groups."
                            } else {
                                "图表尺寸超出图层预算，请缩小窗口或减少比较组。"
                            }.into(),
                        );
                        self.report.resources = Some(renderer.report());
                        return Ok(());
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            self.report.received_sequence = desired_result.request.prefix.received_sequence;
            self.report.resources = Some(renderer.report());
            if renderer.is_generating() || (!current && !awaiting_display) {
                window.request_animation_frame();
            }
            Ok(())
        });
        if let Err(error) = answer {
            self.report.error = Some(error.to_string());
        }
    }

    pub fn paint(&mut self, window: &mut Window, cx: &mut App) {
        if self.capacity_blocked.is_some() {
            if let Some(error) = &self.report.error {
                text(
                    error.clone(),
                    self.bounds.origin + point(px(8.0), px(8.0)),
                    window,
                    cx,
                );
            }
            return;
        }
        let Some(presentation) = &self.displayed else {
            return;
        };
        let plot = self.bounds;
        let spec = &presentation.layer.version.spec;
        let viewport = self.paint_viewport(presentation);
        let units = crate::chart::labels::Unit::axes(
            &presentation.result.request.parameters,
            presentation.result.request.kind,
        );
        if !self.overlay {
            let dataset = &presentation.result.datasets[self.dataset];
            let (bins, tails) = presentation.result.histogram_axis();
            let time_series_interval = presentation.result.request.kind != clicksync_chart::gpu::PlotKind::Histogram
                && matches!(presentation.result.request.parameters.metric,
                    clicksync_chart::Metric::Interval | clicksync_chart::Metric::IntervalTrend);
            self.axes.paint(
                axes::Spec {
                    viewport,
                    plot,
                    outer_right: px(self.report.outer_bounds[0] + self.report.outer_bounds[2]),
                    units,
                    kind: presentation.result.request.kind,
                    tails,
                    interval_ms: time_series_interval.then(|| {
                        dataset
                            .value_band_for(presentation.result.request.view)
                            .map(|band| band.origin.value() + band.quantiles[1])
                    })
                    .flatten(),
                    y_down: spec.y_down,
                    trajectory: self.trajectory,
                    workspace: self.workspace_style,
                    dark: self.dark,
                    scale_factor: window.scale_factor(),
                },
                bins,
                window,
                cx,
            );
        }
        if presentation.result.request.kind != clicksync_chart::gpu::PlotKind::Trajectory
            && let Some(gaps) = &presentation.result.datasets[self.dataset].gaps
        {
            let origin = viewport.origin.x.value();
            gaps.for_each_visible(origin, origin + viewport.width, |[start, end]| {
                let left = (start - origin) / viewport.width;
                let right = (end - origin) / viewport.width;
                window.paint_quad(fill(
                    Bounds {
                        origin: plot.origin
                            + point(plot.size.width * left.max(0.0) as f32, px(0.0)),
                        size: size(
                            plot.size.width * (right.min(1.0) - left.max(0.0)).max(0.0) as f32,
                            plot.size.height,
                        ),
                    },
                    gpui::rgba(if self.dark { 0xe6b85022 } else { 0xb3821922 }),
                ));
            });
        }
        let layer_view = spec.viewport;
        let surface_width = plot.size.width * (layer_view.width / viewport.width) as f32;
        let surface_height = plot.size.height * (layer_view.height / viewport.height) as f32;
        let offset_x = layer_view.origin.x.relative_to(viewport.origin.x) / viewport.width;
        let offset_y = layer_view.origin.y.relative_to(viewport.origin.y) / viewport.height;
        let surface_bounds = Bounds {
            origin: plot.origin
                + point(
                    plot.size.width * offset_x as f32,
                    if spec.y_down {
                        plot.size.height * offset_y as f32
                    } else {
                        plot.size.height * (1.0 - offset_y as f32) - surface_height
                    },
                ),
            size: size(surface_width, surface_height),
        };
        window.with_content_mask(Some(gpui::ContentMask { bounds: plot }), |window| {
            window.paint_windows_surface(surface_bounds, presentation.surface.clone());
        });
        self.report.axes_request_id = presentation.layer.version.spec.request_id;
        if !self.workspace_style {
            text(
                format!(
                    "数据 {} · 分析 {} · 图层 {} · GPU {}",
                    presentation.result.request.prefix.received_sequence,
                    presentation.layer.version.processed_end,
                    presentation.layer.version.published_end,
                    presentation.layer.version.spec.device_epoch
                ),
                point(plot.origin.x, plot.origin.y - px(22.0)),
                window,
                cx,
            );
        }
        if self.trajectory
            && presentation
                .result
                .request
                .analysis
                .as_ref()
                .is_none_or(|analysis| analysis.range.is_none())
        {
            let dataset = &presentation.result.datasets[self.dataset];
            let last = dataset
                .geometry
                .iter()
                .rev()
                .flat_map(|block| block.samples.iter().rev())
                .next();
            if let Some(last) = last {
                let position = plot_position(last.point, plot, viewport, spec);
                window.with_content_mask(Some(gpui::ContentMask { bounds: plot }), |window| {
                    window.paint_quad(gpui::fill(
                        Bounds {
                            origin: position - point(px(3.0), px(3.0)),
                            size: size(px(6.0), px(6.0)),
                        },
                        rgb(if self.overlay {
                            0xef765a
                        } else {
                            crate::ui::design::Palette::for_theme(self.dark).accent
                        }),
                    ));
                });
            }
        }
        if let Some((request, points, source_index)) = &self.linked
            && *request == presentation.result.request.id
        {
            window.with_content_mask(Some(gpui::ContentMask { bounds: plot }), |window| {
                for value in points {
                    let position = plot_position(*value, plot, viewport, spec);
                    if !self.trajectory {
                        window.paint_quad(fill(
                            Bounds {
                                origin: point(position.x, plot.origin.y),
                                size: size(px(1.0), plot.size.height),
                            },
                            gpui::rgba(if self.dark { 0xffffff55 } else { 0x22222255 }),
                        ));
                    }
                    // The foreground overlay draws the active endpoint above all surfaces.
                    if (self.has_inspection() && self.hover.is_some_and(|(_, p)| p == *value))
                        || (self.trajectory && source_index.is_some())
                    {
                        continue;
                    }
                    window.paint_quad(fill(
                        Bounds {
                            origin: position - point(px(LINKED_POINT_RADIUS), px(LINKED_POINT_RADIUS)),
                            size: size(px(2.0 * LINKED_POINT_RADIUS), px(2.0 * LINKED_POINT_RADIUS)),
                        },
                        rgb(if self.dark { 0xffffff } else { 0x111111 }),
                    ));
                }
            });
        }
    }

    /// Dataset and report diagnostics for the native pointer probe.
    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn hover_readout(&self) -> Vec<(&'static str, String)> {
        let Some(presentation) = &self.displayed else {
            return Vec::new();
        };
        let units = crate::chart::labels::Unit::axes(
            &presentation.result.request.parameters,
            presentation.result.request.kind,
        );
        let readout = self.hover;
        let mut rows = Vec::new();
        if presentation.result.datasets.len() > 1
            && (readout.is_some() || self.histogram_hover.is_some())
        {
            rows.push((
                if self.english { "Dataset" } else { "数据组" },
                ["A", "B", "C"][self.dataset.min(2)].to_owned(),
            ));
        }
        if let Some(bin) = self.histogram_hover {
            let (bins, tails) = presentation.result.histogram_axis();
            rows.push((
                if self.english {
                    "Value"
                } else {
                    "数值区间"
                },
                format!(
                    "{} {}",
                    units[0].histogram_range_with_tails(
                        presentation.result.request.parameters.metric,
                        bin,
                        presentation.result.datasets[self.dataset].histogram.last() == Some(&bin),
                        tails.at(bins, bin),
                    ),
                    units[0].symbol()
                ),
            ));
            rows.push((
                if self.english { "Samples" } else { "样本数" },
                bin.count.to_string(),
            ));
            if units[1] == crate::chart::labels::Unit::Percent {
                rows.push((
                    if self.english { "Share" } else { "占比" },
                    format!("{:.2}%", bin.value),
                ));
            }
        } else if presentation.result.request.kind != clicksync_chart::gpu::PlotKind::Histogram
            && let Some((index, point)) = readout
        {
            rows.push((
                if self.english {
                    "Report"
                } else {
                    "报告序号"
                },
                format!("#{index}"),
            ));
            rows.push((
                if self.trajectory {
                    "X"
                } else if self.english {
                    "Time"
                } else {
                    "时间"
                },
                format!("{} {}", units[0].readout(point.x), units[0].symbol()),
            ));
            rows.push((
                if self.trajectory {
                    "Y"
                } else if self.english {
                    "Value"
                } else {
                    "数值"
                },
                format!("{} {}", units[1].readout(point.y), units[1].symbol()),
            ));
        }
        rows
    }
}

fn plot_position(
    value: clicksync_chart::Point,
    plot: Bounds<Pixels>,
    viewport: Viewport,
    spec: &RenderSpec,
) -> Point<Pixels> {
    point(
        plot_x(value.x, plot, viewport),
        plot.origin.y
            + plot.size.height
                * spec.y_fraction(value.y.relative_to(viewport.origin.y) / viewport.height) as f32,
    )
}

fn plot_x(value: clicksync_chart::Coordinate, plot: Bounds<Pixels>, viewport: Viewport) -> Pixels {
    plot.origin.x + plot.size.width * (value.relative_to(viewport.origin.x) / viewport.width) as f32
}

pub(crate) fn workspace_plot_bounds(outer: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds {
        origin: outer.origin + point(px(48.0), px(10.0)),
        size: size(
            (outer.size.width - px(56.0)).max(px(1.0)),
            (outer.size.height - px(38.0)).max(px(1.0)),
        ),
    }
}

fn equal_scale(mut view: Viewport, aspect: f64) -> Viewport {
    // A fitted viewport satisfies one of these exact construction relations.
    // Reversing multiplication with division can differ by one ULP; applying
    // both maxima again would slowly enlarge a restored, already fitted view.
    if view.width == view.height * aspect || view.height == view.width / aspect {
        return view;
    }
    let width = view.width.max(view.height * aspect);
    let height = view.height.max(view.width / aspect);
    view.origin.x = shift(view.origin.x, -(width - view.width) / 2.0);
    view.origin.y = shift(view.origin.y, -(height - view.height) / 2.0);
    view.width = width;
    view.height = height;
    view
}

fn pixel_aligned_plot(bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let aligned = |value: Pixels| px((f32::from(value) * scale).round() / scale);
    Bounds {
        origin: point(aligned(bounds.origin.x), aligned(bounds.origin.y)),
        size: size(
            aligned(bounds.size.width).max(px(1.0 / scale)),
            aligned(bounds.size.height).max(px(1.0 / scale)),
        ),
    }
}

fn same_surface(a: &RenderSpec, b: &RenderSpec) -> bool {
    a.width == b.width
        && a.height == b.height
        && a.device_epoch == b.device_epoch
        && a.y_down == b.y_down
        && a.radius == b.radius
        && a.line_width == b.line_width
        && a.color == b.color
        && a.auxiliary_color == b.auxiliary_color
        && a.clip == b.clip
        && a.style_version == b.style_version
}

fn stable_value_axis(current: Viewport, mut required: Viewport) -> Viewport {
    let bottom = required.origin.y.relative_to(current.origin.y);
    let top = bottom + required.height;
    let padding = current.height.max(required.height) * 0.1;
    let bottom = if bottom < 0.0 {
        let expanded = bottom - padding;
        if current.origin.y.value() >= 0.0 && required.origin.y.value() >= 0.0 {
            expanded.max(-current.origin.y.value())
        } else {
            expanded
        }
    } else {
        0.0
    };
    let top = if top > current.height {
        top + padding
    } else {
        current.height
    };
    // Keep X following live data; Y only expands with room for boundary jitter.
    required.origin.y = shift_view(current.origin.y, bottom);
    required.height = top - bottom;
    required
}

fn stable_trajectory(current: Viewport, required: Viewport) -> Viewport {
    let x = required.origin.x.relative_to(current.origin.x);
    let y = required.origin.y.relative_to(current.origin.y);
    if x >= 0.0
        && y >= 0.0
        && x + required.width <= current.width
        && y + required.height <= current.height
    {
        return current;
    }
    let left = x.min(0.0);
    let top = y.min(0.0);
    let width = current.width.max(x + required.width) - left;
    let height = current.height.max(y + required.height) - top;
    // Grow only as far as the full trajectory requires, without doubling jumps.
    let scale = (width / current.width).max(height / current.height);
    Viewport {
        origin: clicksync_chart::Point {
            x: shift_view(
                current.origin.x,
                left - (current.width * scale - width) / 2.0,
            ),
            y: shift_view(
                current.origin.y,
                top - (current.height * scale - height) / 2.0,
            ),
        },
        width: current.width * scale,
        height: current.height * scale,
    }
}

fn same_visible_geometry(
    a: &crate::chart::DatasetChart,
    b: &crate::chart::DatasetChart,
    viewport: Viewport,
) -> bool {
    if a.histogram != b.histogram {
        return false;
    }
    let visible = |block: &&Arc<clicksync_chart::GeometryBlock>| {
        let x = block.origin.x.relative_to(viewport.origin.x);
        x + block.bounds[1] >= 0.0 && x + block.bounds[0] <= viewport.width
    };
    let mut left = a.geometry.iter().filter(visible);
    let mut right = b.geometry.iter().filter(visible);
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(a), Some(b))
                if Arc::ptr_eq(a, b)
                    || (a.id == b.id
                        && a.content_version == b.content_version
                        && a.origin == b.origin
                        && a.source_range == b.source_range) => {}
            _ => return false,
        }
    }
}

fn shift(coordinate: clicksync_chart::Coordinate, offset: f64) -> clicksync_chart::Coordinate {
    use clicksync_chart::Coordinate;
    match coordinate {
        Coordinate::Integer(value) => {
            Coordinate::Integer(value.saturating_add(offset.round() as i64))
        }
        Coordinate::Time { ticks, frequency } => Coordinate::Time {
            ticks: (ticks as i128 + (offset * frequency as f64 / 1000.0).round() as i128)
                .clamp(0, u64::MAX as i128) as u64,
            frequency,
        },
        Coordinate::Scalar(value) => Coordinate::Scalar(value + offset),
    }
}

pub(crate) fn shift_view(
    coordinate: clicksync_chart::Coordinate,
    offset: f64,
) -> clicksync_chart::Coordinate {
    use clicksync_chart::Coordinate;
    if offset == 0.0 {
        return coordinate;
    }
    // Viewports may sit between integer samples; retain the integer domain for huge origins.
    match coordinate {
        Coordinate::Integer(value) if value.unsigned_abs() < (1_u64 << 52) => {
            Coordinate::Scalar(value as f64 + offset)
        }
        _ => shift(coordinate, offset),
    }
}

fn text(value: String, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    chart_text(value, position, window, cx, false, false);
}

pub(crate) fn dataset_color(dark: bool, side: usize) -> u32 {
    match side {
        1 => 0xef765a,
        2 => 0x59b38f,
        _ => crate::ui::design::Palette::for_theme(dark).accent,
    }
}

fn plot_color(dark: bool, side: usize, kind: clicksync_chart::gpu::PlotKind) -> [f32; 4] {
    use clicksync_chart::gpu::PlotKind;
    let color = dataset_color(dark, side);
    let light_histogram = !dark && kind == PlotKind::Histogram;
    // Coral and mint need a darker tint to resolve small bars on the light tail bands.
    let strength = if light_histogram && matches!(side, 1 | 2) {
        0.76
    } else {
        1.0
    };
    let opacity = match kind {
        PlotKind::Histogram if light_histogram => 0.94,
        PlotKind::Trajectory => 0.72,
        _ => 0.66,
    };
    [
        (color >> 16) as f32 / 255.0 * strength,
        ((color >> 8) & 255) as f32 / 255.0 * strength,
        (color & 255) as f32 / 255.0 * strength,
        opacity,
    ]
}

fn chart_text(
    value: String,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
    workspace: bool,
    dark: bool,
) {
    chart_text_aligned(value, position, 0.0, window, cx, workspace, dark);
}

fn chart_text_aligned(
    value: String,
    mut position: Point<Pixels>,
    align: f32,
    window: &mut Window,
    cx: &mut App,
    workspace: bool,
    dark: bool,
) {
    let line = axes::shape_label(value, workspace, dark, window);
    position.x -= line.width * align;
    if let Err(error) = line.paint(position, px(16.0), window, cx) {
        eprintln!("chart labels: {error}");
    }
}
