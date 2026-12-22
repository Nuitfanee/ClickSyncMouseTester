use crate::backend::{Backend, CapturePhase, SessionPrefix};
mod bounds;
mod assembly;
pub use bounds::{BoundsWork, ValueBand};
mod focus;
pub(crate) use focus::{FocusViewport, TimeWindow};
pub mod gaps;
mod link;
pub(crate) mod lod;
pub(crate) mod pacing;
mod prewarm;
mod shared_analysis;
mod statistics_worker;
pub use link::LinkedResult;
pub(crate) use link::histogram_bin;
pub mod labels;
use clicksync_chart::{
    ChartEngine, ChartParameters, DatasetId, ExactQueryResult, FixedPrefix, Integrity,
    gpu::{PlotKind, PreparedScene},
};
use clicksync_core::{SessionEvent, SessionSnapshot, SessionStatus};
use std::{
    ops::Range,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const ANALYSIS_BLOCK: usize = 8192;
// Small immutable tails reduce live COW, hit-tree and GPU upload work.
pub(crate) const GEOMETRY_BLOCK: usize = 1024;
pub(crate) const CACHE_SOFT_LIMIT: usize = 1536 * 1024 * 1024;
pub(crate) const CAPTURE_HEADROOM: usize = 256 * 1024 * 1024;

#[cfg(test)]
#[path = "chart/bounds_tests.rs"]
mod bounds_tests;
#[cfg(test)]
#[path = "chart/multiview_tests.rs"]
mod multiview_tests;

pub mod trial;

#[derive(Clone)]
pub struct ChartRequest {
    pub id: u64,
    pub source_version: u64,
    pub prefix: Arc<SessionPrefix>,
    pub parameters: ChartParameters,
    pub dataset_cpi: Vec<(u32, Option<f64>)>,
    pub secondary_metric: Option<clicksync_chart::Metric>,
    pub kind: PlotKind,
    pub view: ViewMode,
    pub analysis: Option<crate::product::performance_analysis::PlotAnalysis>,
}

impl ChartRequest {
    /// Choosing how to bin samples does not change either axis' coordinate system.
    pub(crate) fn same_plot_axes(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.parameters.metric == other.parameters.metric
            && self.parameters.time_basis == other.parameters.time_basis
            && self.parameters.histogram.map(|spec| spec.scale)
                == other.parameters.histogram.map(|spec| spec.scale)
    }

    /// The polling-rate curve automatically shows the full recording, including its extrema.
    pub(crate) fn global_polling_rate_view(&self) -> bool {
        self.view == ViewMode::FullSession
            && self.parameters.metric == clicksync_chart::Metric::Frequency
    }

    pub(crate) fn supports_focus(&self) -> bool {
        self.kind != PlotKind::Trajectory
            && crate::product::performance_layout::supports_focus(
                self.parameters.metric,
                self.kind == PlotKind::Histogram,
            )
    }

    pub(crate) fn trend_metrics(&self) -> impl Iterator<Item = clicksync_chart::Metric> {
        use clicksync_chart::Metric;
        let enabled = self.analysis.as_ref().is_some_and(|a| a.options.trend)
            && !matches!(self.kind, PlotKind::Trajectory | PlotKind::Histogram);
        [Some(self.parameters.metric), self.secondary_metric]
            .into_iter()
            .flatten()
            .filter_map(move |metric| match (enabled, metric) {
                (true, Metric::Count(axis)) => Some(Metric::CountTrend(axis)),
                (true, Metric::Interval) => Some(Metric::IntervalTrend),
                _ => None,
            })
    }

    pub fn parameters_for(&self, key: u32) -> ChartParameters {
        let mut parameters = self.parameters.clone();
        if let Some((_, cpi)) = self.dataset_cpi.iter().find(|(id, _)| *id == key) {
            parameters.cpi = *cpi;
        }
        parameters
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewMode {
    Follow { window_ms: f64 },
    Fixed(clicksync_chart::gpu::Viewport),
    FullSession,
}

#[derive(Clone)]
pub struct DatasetChart {
    pub device_key: u32,
    pub scene: Arc<PreparedScene>,
    pub work: clicksync_chart::Work,
    pub geometry: Vec<Arc<clicksync_chart::GeometryBlock>>,
    pub hit_index: Arc<clicksync_chart::query::hit::HitIndex>,
    pub histogram: Vec<clicksync_chart::analysis::histogram::HistogramBin>,
    pub histogram_layout: Option<clicksync_chart::HistogramLayout>,
    /// Actual finite sample extrema after the metric transform and range filter.
    pub histogram_extent: Option<[f64; 2]>,
    pub plot_origin: clicksync_chart::Point,
    pub plot_bounds: [f64; 4],
    pub value_band: Option<ValueBand>,
    follow_band: Option<(f64, Option<ValueBand>)>,
    pub bounds_work: BoundsWork,
    pub gaps: Option<Arc<gaps::GapIndex>>,
    pub statistics: Option<Arc<clicksync_chart::analysis::detail::DetailStatistics>>,
    pub histogram_statistics: Option<clicksync_chart::analysis::detail::HistogramStatistics>,
    link_index: Option<Arc<link::LinkIndex>>,
    exact_primary: Vec<Arc<clicksync_chart::GeometryBlock>>,
    exact_secondary: Vec<Arc<clicksync_chart::GeometryBlock>>,
}

impl DatasetChart {
    fn set_histogram(&mut self, data: clicksync_chart::analysis::histogram::HistogramData) {
        self.histogram = data.bins;
        self.histogram_layout = data.layout;
        self.histogram_extent = data.extent;
    }

    pub(crate) fn value_band_for(&self, mode: ViewMode) -> Option<ValueBand> {
        if let ViewMode::Follow { window_ms } = mode
            && let Some((cached_window, band)) = self.follow_band
            && cached_window == window_ms
        {
            return band;
        }
        self.value_band
    }
}

pub struct ChartResult {
    pub request: ChartRequest,
    pub datasets: Vec<DatasetChart>,
    pub byte_budget: Option<Arc<clicksync_core::SharedByteBudget>>,
    managed: Vec<Arc<clicksync_core::BudgetReservation>>,
    pub stage: ChartStage,
    /// Trend geometry is tied to this fixed input, independently of the newer
    /// raw layer. Exact hover/query continues to use `request` and raw geometry.
    pub trend: Option<Arc<TrendLayer>>,
}

pub struct TrendLayer {
    pub request: ChartRequest,
    blocks: Vec<(u32, Vec<Arc<clicksync_chart::gpu::PreparedBlock>>)>,
    _managed: Vec<Arc<clicksync_core::BudgetReservation>>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ChartStage {
    Base,
    Geometry,
    Complete,
}

impl ChartResult {
    pub(crate) fn publication_version(&self) -> (u64, u64, ChartStage) {
        (
            self.request.id,
            self.trend
                .as_ref()
                .map_or(0, |trend| trend.request.prefix.received_sequence),
            self.stage,
        )
    }

    fn attach_trend(&mut self, trend: Arc<TrendLayer>) {
        if !same_presentation(&self.request, &trend.request)
            || self.request.prefix.complete != trend.request.prefix.complete
            || trend.request.prefix.received_sequence > self.request.prefix.received_sequence
        {
            return;
        }
        for dataset in &mut self.datasets {
            if let Some((_, blocks)) = trend
                .blocks
                .iter()
                .find(|(key, _)| *key == dataset.device_key)
            {
                Arc::make_mut(&mut dataset.scene)
                    .blocks
                    .retain(|block| block.key.kind & (1 << 17) == 0);
                Arc::make_mut(&mut dataset.scene)
                    .blocks
                    .extend(blocks.iter().cloned());
            }
        }
        self.trend = Some(trend);
    }
    /// Conservative retained-payload cost; shared blocks counted only once in
    /// this result. Used for eviction, never as a replacement allocation lease.
    pub(crate) fn retained_bytes(&self) -> usize {
        let mut blocks = std::collections::HashSet::new();
        self.managed
            .iter()
            .map(|lease| lease.bytes())
            .sum::<usize>()
            + self.trend.as_ref().map_or(0, |trend| {
                trend._managed.iter().map(|lease| lease.bytes()).sum()
            })
            + self
                .datasets
                .iter()
                .flat_map(|dataset| {
                    dataset
                        .exact_primary
                        .iter()
                        .chain(&dataset.exact_secondary)
                        .chain(&dataset.geometry)
                })
                .filter(|block| blocks.insert(Arc::as_ptr(block) as usize))
                .map(|block| block.allocation.as_ref().map_or(0, |lease| lease.bytes()))
                .sum::<usize>()
            + self
                .datasets
                .iter()
                .map(|dataset| {
                    dataset.hit_index.cached_index_bytes()
                        + dataset
                            .scene
                            .blocks
                            .iter()
                            .map(|b| b.instances.cached_payload_bytes())
                            .sum::<usize>()
                })
                .sum::<usize>()
    }
    /// View policy changes presentation only; retain the immutable payload and its leases.
    pub(crate) fn with_view(&self, id: u64, view: ViewMode) -> Self {
        Self {
            request: ChartRequest {
                id,
                view,
                ..self.request.clone()
            },
            datasets: self.datasets.clone(),
            byte_budget: self.byte_budget.clone(),
            managed: self.managed.clone(),
            stage: self.stage,
            trend: self.trend.clone(),
        }
    }

    pub fn viewport(&self, device_key: u32) -> Result<clicksync_chart::gpu::Viewport, String> {
        self.viewport_for(device_key, self.request.view)
    }

    fn viewport_for(
        &self,
        device_key: u32,
        mode: ViewMode,
    ) -> Result<clicksync_chart::gpu::Viewport, String> {
        use clicksync_chart::{Coordinate, Point, gpu::Viewport};
        if let ViewMode::Fixed(viewport) = mode {
            return Ok(viewport);
        }
        let dataset = self
            .datasets
            .iter()
            .find(|d| d.device_key == device_key)
            .ok_or("unknown chart dataset")?;
        if self.request.kind == PlotKind::Histogram
            && let Some(grid) = self.datasets.iter().find_map(|d| d.histogram_layout)
        {
            // A bin grid has its own unit. In particular, sub-millisecond peaks can
            // occupy a much smaller span than the minimum used by time plots.
            let span = grid.maximum - grid.minimum;
            let (x, width) = padded_axis(Coordinate::Scalar(grid.minimum), 0.0, span, span, 0.02);
            let peak = self.datasets.iter()
                .filter(|dataset| !dataset.histogram.is_empty())
                .map(|dataset| dataset.plot_origin.y.value() + dataset.plot_bounds[3])
                .fold(0.0_f64, f64::max);
            return Ok(Viewport {
                origin: Point { x, y: Coordinate::Scalar(0.0) },
                width,
                height: if peak > 0.0 { peak * 1.05 } else { 1.0 },
            });
        }
        let origin = dataset.plot_origin;
        let mut bounds = [0.0_f64; 4];
        for dataset in &self.datasets {
            let x = dataset.plot_origin.x.relative_to(origin.x);
            let y = dataset.plot_origin.y.relative_to(origin.y);
            bounds[0] = bounds[0].min(x + dataset.plot_bounds[0]);
            bounds[1] = bounds[1].max(x + dataset.plot_bounds[1]);
            bounds[2] = bounds[2].min(y + dataset.plot_bounds[2]);
            bounds[3] = bounds[3].max(y + dataset.plot_bounds[3]);
        }
        let mut width = (bounds[1] - bounds[0]).max(1.0);
        let height = (bounds[3] - bounds[2]).max(1.0);
        if let ViewMode::Follow { window_ms } = mode {
            bounds[0] = (bounds[1] - window_ms).max(bounds[0]);
            width = window_ms;
        }
        let (x, width) = padded_axis(origin.x, bounds[0], bounds[1], width, 0.02);
        let (y, height) = padded_axis(origin.y, bounds[2], bounds[3], height, 0.05);
        Ok(Viewport {
            origin: Point { x, y },
            width,
            height,
        })
    }

    pub fn workspace_viewport(
        &self,
        device_key: u32,
    ) -> Result<clicksync_chart::gpu::Viewport, String> {
        self.workspace_viewport_for(
            device_key,
            self.request.view,
            !self.request.global_polling_rate_view(),
        )
    }

    pub fn full_workspace_viewport(
        &self,
        device_key: u32,
    ) -> Result<clicksync_chart::gpu::Viewport, String> {
        self.workspace_viewport_for(device_key, ViewMode::FullSession, false)
    }

    fn workspace_viewport_for(
        &self,
        device_key: u32,
        mode: ViewMode,
        focus: bool,
    ) -> Result<clicksync_chart::gpu::Viewport, String> {
        let mut viewport = self.viewport_for(device_key, mode)?;
        if matches!(mode, ViewMode::Fixed(_)) || self.request.kind == PlotKind::Histogram {
            return Ok(viewport);
        }
        if matches!(mode, ViewMode::Follow { .. }) {
            let full = self.viewport_for(device_key, ViewMode::FullSession)?;
            if full.width < viewport.width {
                viewport.origin.x = full.origin.x;
                viewport.width = full.width;
            }
        }
        if self.request.kind == PlotKind::Trajectory {
            return Ok(viewport);
        }
        if focus && mode == ViewMode::FullSession {
            let start = self
                .request
                .analysis
                .as_ref()
                .and_then(|analysis| analysis.range)
                .map_or(0.0, |range| range.0);
            // Use unpadded extents so a short recording keeps its complete time range.
            if self.datasets.iter().any(|dataset| {
                !dataset.geometry.is_empty()
                    && dataset.plot_origin.x.value() + dataset.plot_bounds[1] - start > 1000.0
            }) {
                viewport.origin.x = shifted(
                    viewport.origin.x,
                    clicksync_chart::Coordinate::Scalar(start).relative_to(viewport.origin.x),
                );
                viewport.width = 1000.0;
            }
        }
        if focus
            && self
                .datasets
                .iter()
                .filter(|dataset| !dataset.geometry.is_empty())
                .all(|dataset| dataset.value_band_for(mode).is_some())
        {
            let origin = self
                .datasets
                .iter()
                .find(|d| d.device_key == device_key)
                .unwrap()
                .plot_origin
                .y;
            if let Some(axis) = focus::value_axis(
                self.request.parameters.metric,
                origin,
                self.datasets
                    .iter()
                    .filter_map(|dataset| dataset.value_band_for(mode)),
            ) {
                (viewport.origin.y, viewport.height) = axis;
                return Ok(viewport);
            }
        }
        let origin = self
            .datasets
            .iter()
            .find(|d| d.device_key == device_key)
            .ok_or("unknown chart dataset")?
            .plot_origin;
        let mut minimum = 0.0_f64;
        let mut maximum = 0.0_f64;
        for dataset in &self.datasets {
            let offset = dataset.plot_origin.y.relative_to(origin.y);
            minimum = minimum.min(offset + dataset.plot_bounds[2]);
            maximum = maximum.max(offset + dataset.plot_bounds[3]);
        }
        let floor = match self.request.parameters.metric {
            clicksync_chart::Metric::Interval | clicksync_chart::Metric::IntervalTrend => 0.5,
            clicksync_chart::Metric::Velocity(_) | clicksync_chart::Metric::PathSpeed => 0.01,
            _ => 1.0,
        };
        let span = (maximum - minimum)
            .max(maximum.abs().max(minimum.abs()) * 0.1)
            .max(floor);
        (viewport.origin.y, viewport.height) = padded_axis(origin.y, minimum, maximum, span, 0.05);
        Ok(viewport)
    }

    pub fn eligible_for(&self, target: &ChartRequest) -> bool {
        same_presentation(&self.request, target)
            && self.request.prefix.received_sequence <= target.prefix.received_sequence
            && self.datasets.iter().all(|d| {
                target.prefix.datasets.iter().any(|(key, snapshot)| {
                    *key == d.device_key
                        && snapshot.generation() == d.scene.state.data_version.unwrap().generation
                        && snapshot.event_count() >= d.scene.state.processed_end
                        && fixed(*key, snapshot, target.prefix.complete)
                            .version()
                            .integrity
                            == d.scene.state.data_version.unwrap().integrity
                })
            })
    }

    pub fn query(&self, device_key: u32, range: Range<usize>) -> Result<ExactQueryResult, String> {
        let snapshot = self.snapshot(device_key)?;
        let geometry = self
            .datasets
            .iter()
            .find(|d| d.device_key == device_key)
            .map(|d| d.exact_primary.as_slice());
        clicksync_chart::query::query_with_samples(
            fixed(device_key, snapshot, self.request.prefix.complete),
            range,
            &self.request.parameters_for(device_key),
            geometry,
        )
        .map_err(|error| error.to_string())
    }
    pub fn query_secondary(
        &self,
        device_key: u32,
        range: Range<usize>,
    ) -> Result<Option<ExactQueryResult>, String> {
        let Some(metric) = self.request.secondary_metric else {
            return Ok(None);
        };
        let mut parameters = self.request.parameters_for(device_key);
        parameters.metric = metric;
        let geometry = self
            .datasets
            .iter()
            .find(|d| d.device_key == device_key)
            .map(|d| d.exact_secondary.as_slice());
        clicksync_chart::query::query_with_samples(
            fixed(
                device_key,
                self.snapshot(device_key)?,
                self.request.prefix.complete,
            ),
            range,
            &parameters,
            geometry,
        )
        .map(Some)
        .map_err(|e| e.to_string())
    }

    pub fn snapshot(&self, device_key: u32) -> Result<&SessionSnapshot, String> {
        self.request
            .prefix
            .datasets
            .iter()
            .find(|(key, _)| *key == device_key)
            .map(|(_, snapshot)| &**snapshot)
            .ok_or_else(|| "unknown chart dataset".into())
    }

    pub(crate) fn trajectory_report(
        &self,
        device_key: u32,
        index: usize,
    ) -> Option<clicksync_chart::query::TrajectoryReport> {
        let snapshot = self.snapshot(device_key).ok()?;
        let prefix = fixed(device_key, snapshot, self.request.prefix.complete);
        clicksync_chart::query::trajectory_report(prefix, index)
    }

    pub(crate) fn query_summary(
        &self,
        key: u32,
        range: Range<usize>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<clicksync_chart::query::summary::Summary, String> {
        let snapshot = self.snapshot(key)?;
        if range.start > range.end || range.end > snapshot.event_count() {
            return Err("invalid query range".into());
        }
        let dataset = self
            .datasets
            .iter()
            .find(|dataset| dataset.device_key == key)
            .ok_or("unknown chart dataset")?;
        let parameters = self.request.parameters_for(key);
        let bytes = clicksync_chart::query::summary::scratch_bytes(range.len(), parameters.metric)
            .ok_or("query capacity overflow")?;
        let _scratch = self
            .byte_budget
            .as_ref()
            .map(|budget| budget.try_reserve(bytes))
            .transpose()
            .map_err(|error| error.to_string())?;
        let secondary = self.request.secondary_metric.map(|metric| ChartParameters {
            metric,
            ..parameters.clone()
        });
        clicksync_chart::query::summary::summarize(
            fixed(key, snapshot, self.request.prefix.complete),
            range,
            &parameters,
            &dataset.exact_primary,
            secondary
                .as_ref()
                .map(|p| (p, dataset.exact_secondary.as_slice())),
            self.request
                .analysis
                .as_ref()
                .and_then(|analysis| analysis.range),
            cancelled,
        )
        .map_err(|error| error.to_string())
    }

    /// Export readers keep the request's original fixed prefix even after reset.
    pub fn export_events(
        &self,
        device_key: u32,
    ) -> Result<impl ExactSizeIterator<Item = SessionEvent> + '_, String> {
        Ok(self.snapshot(device_key)?.events())
    }
}

fn fixed(key: u32, snapshot: &SessionSnapshot, complete: bool) -> FixedPrefix<'_> {
    let prefix = FixedPrefix::new(DatasetId(key as u64), snapshot);
    if !complete && prefix.version().integrity == Integrity::Complete {
        prefix.with_integrity(Integrity::Incomplete)
    } else {
        prefix
    }
}

/// Stop acknowledgment is followed by owner drain before freezing the final
/// prefix. Capture cancellation/control never uses the chart queue.
pub fn stop_and_freeze(backend: &Backend, timeout: Duration) -> Result<Arc<SessionPrefix>, String> {
    let started = Instant::now();
    let ack = backend.execute(clicksync_core::protocol::ControlCommand::Stop, timeout)?;
    loop {
        let remaining = timeout
            .checked_sub(started.elapsed())
            .ok_or("capture drain deadline exceeded")?;
        let prefix = backend.capture_prefix(remaining)?;
        if prefix.generation != ack.generation {
            return Err("capture generation changed during drain".into());
        }
        if prefix.received_sequence == ack.queued
            && matches!(prefix.phase, CapturePhase::Stopped | CapturePhase::Faulted)
            && prefix
                .datasets
                .iter()
                .all(|(_, snapshot)| snapshot.status() == SessionStatus::Stopped)
        {
            return Ok(prefix);
        }
        thread::sleep(Duration::from_millis(2));
    }
}

type ChartAnswer = Result<Arc<ChartResult>, String>;

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct SchedulerReport {
    pub scheduling_turns: u64,
    pub active_requests: usize,
    pub pending_requests: usize,
    pub merged_targets: u64,
    pub processed_targets: u64,
    pub discarded_targets: u64,
    pub view_steps: [u64; trial::MAX_DEMANDS],
    pub view_completions: [u64; trial::MAX_DEMANDS],
    pub max_step_us: [u64; trial::MAX_DEMANDS],
    pub max_assembly_us: [u64; trial::MAX_DEMANDS],
    pub cached_value_bytes: [usize; trial::MAX_DEMANDS],
    pub cached_engines: [usize; trial::MAX_DEMANDS],
    pub peak_cached_value_bytes: usize,
    pub prewarm_bytes: usize,
    pub prewarm_hits: u64,
    pub display_bytes: usize,
    pub display_builds: u64,
    pub display_max_step_us: u64,
}

#[derive(Default)]
struct Mailbox {
    report: SchedulerReport,
    demands: [DemandMailbox; trial::MAX_DEMANDS],
    schedule: trial::DemandSchedule,
    reclaim: bool,
}

#[derive(Default)]
struct DemandMailbox {
    owner: u64,
    revision: u64,
    target: Option<ChartRequest>,
    pending: Option<ChartRequest>,
    result: Option<ChartAnswer>,
    preview: Option<ChartAnswer>,
    presented: Option<(u64, u64, ChartStage)>,
    quota: usize,
}

pub struct ChartWorker {
    display: Arc<lod::Service>,
    budget: Arc<clicksync_core::SharedByteBudget>,
    capture_budget: Arc<clicksync_core::SharedByteBudget>,
    capture_priority: Arc<AtomicBool>,
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    updates: Arc<UpdateSignal>,
    statistics: Arc<statistics_worker::StatisticsWorker>,
}

#[derive(Default)]
pub(crate) struct UpdateSignal {
    ready: AtomicBool,
    waker: Mutex<Option<std::task::Waker>>,
}

impl UpdateSignal {
    fn notify(&self) {
        self.ready.store(true, Ordering::Release);
        let waker = self.waker.lock().unwrap().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
    pub(crate) async fn wait(&self) {
        std::future::poll_fn(|cx| {
            *self.waker.lock().unwrap() = Some(cx.waker().clone());
            if self.ready.swap(false, Ordering::AcqRel) {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await
    }
}

impl ChartWorker {
    pub fn spawn() -> Self {
        Self::spawn_with_budget(clicksync_core::SharedByteBudget::new(
            clicksync_core::SessionConfig::default().managed_memory_budget_bytes,
        ))
    }
    pub fn spawn_with_budget(budget: Arc<clicksync_core::SharedByteBudget>) -> Self {
        let capture_budget = budget;
        let budget = clicksync_core::SharedByteBudget::child(
            capture_budget.clone(),
            capture_budget.limit_bytes(),
        );
        let mailbox = Arc::new((Mutex::new(Mailbox::default()), Condvar::new()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let updates = Arc::new(UpdateSignal::default());
        let capture_priority = Arc::new(AtomicBool::new(false));
        let display = lod::Service::new(budget.clone(), mailbox.clone(), updates.clone());
        let statistics = Arc::new(statistics_worker::StatisticsWorker::spawn(
            mailbox.clone(),
            updates.clone(),
        ));
        let thread = {
            let display = display.clone();
            let statistics = statistics.clone();
            let capture_priority = capture_priority.clone();
            let updates = updates.clone();
            let budget = budget.clone();
            let mailbox = mailbox.clone();
            let cancelled = cancelled.clone();
            thread::spawn(move || {
                let mut priority = clicksync_capture::thread_priority::ThreadPriority::below_normal();
                let mut scheduler = trial::CooperativeTrial::with_budget(budget.clone());
                scheduler.defer_statistics = true;
                let mut prewarm = prewarm::Prewarm::new(budget.clone());
                let mut display_work = lod::Work::default();
                let mut revisions = [0; trial::MAX_DEMANDS];
                // Worker retains final ownership until every view/query releases
                // the result. UI Arc drops cannot destroy a large CPU payload.
                let mut published: Vec<Arc<ChartResult>> = Vec::new();
                let mut pressure_reclaimed = false;
                while !cancelled.load(Ordering::Acquire) {
                    published.retain(|result| Arc::strong_count(result) > 1);
                    let mut retired: [Option<trial::Demand>; trial::MAX_DEMANDS] =
                        std::array::from_fn(|_| None);
                    let mut cached = None;
                    let allow_prewarm;
                    {
                        let (lock, wake) = &*mailbox;
                        let mut state = lock.lock().expect("chart mailbox");
                        loop {
                            scheduler.set_schedule(state.schedule);
                            let pending = state.demands.iter().enumerate().any(|(slot, demand)| {
                                state.schedule.includes(slot) && demand.pending.is_some()
                            });
                            let retired = state
                                .demands
                                .iter()
                                .enumerate()
                                .any(|(slot, demand)| revisions[slot] != demand.revision);
                            state.report.active_requests = usize::from(!scheduler.is_idle());
                            state.report.pending_requests = scheduler.pending_count()
                                + state
                                    .demands
                                    .iter()
                                    .enumerate()
                                    .filter(|(slot, demand)| {
                                        state.schedule.includes(*slot) && demand.pending.is_some()
                                    })
                                    .count();
                            if !scheduler.is_idle()
                                || pending
                                || retired
                                || prewarm.runnable()
                                || display.pending(&display_work)
                                || std::mem::take(&mut state.reclaim)
                                || cancelled.load(Ordering::Acquire)
                            {
                                break;
                            }
                            if published.is_empty()
                                && !display.has_readers()
                                && !display_work.needs_reap()
                            {
                                state = wake.wait(state).expect("chart mailbox wake");
                            } else {
                                let (next, timeout) = wake
                                    .wait_timeout(state, Duration::from_millis(50))
                                    .expect("chart mailbox wake");
                                state = next;
                                // Reap outside the mailbox lock, without waking UI.
                                if timeout.timed_out() {
                                    break;
                                }
                            }
                        }
                        if cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        let next_slot = scheduler.next_slot();
                        allow_prewarm =
                            !capture_priority.load(Ordering::Acquire)
                                && !state.demands.iter().filter_map(|d| d.target.as_ref()).any(
                                    |r| {
                                        matches!(
                                            r.prefix.phase,
                                            CapturePhase::Collecting | CapturePhase::Draining
                                        )
                                    },
                                );
                        for (slot, demand) in state.demands.iter_mut().enumerate() {
                            if demand.quota > 0 {
                                scheduler
                                    .set_quota(slot, demand.quota)
                                    .expect("validated chart quota");
                            }
                            if revisions[slot] != demand.revision {
                                retired[slot] =
                                    Some(scheduler.retire(slot).expect("valid chart slot"));
                                revisions[slot] = demand.revision;
                            }
                            if Some(slot) == next_slot
                                && let Some(target) = &demand.target
                            {
                                if scheduler.slot_idle(slot)
                                    && demand.pending.is_some()
                                    && let Some(result) = prewarm.find(target)
                                {
                                    cached = Some((slot, demand.pending.take().unwrap(), result));
                                } else {
                                    scheduler.receive_latest(slot, target, &mut demand.pending);
                                }
                            }
                        }
                        state.report.active_requests = usize::from(!scheduler.is_idle());
                        state.report.pending_requests = scheduler.pending_count();
                    }
                    // Set only on transitions, on the worker itself and outside the mailbox lock.
                    if let Some(error) = priority.set_active(capture_priority.load(Ordering::Acquire)) {
                        eprintln!("chart worker thread priority unchanged or restore failed: {error}");
                    }
                    // Large history caches must never be freed while UI poll waits on this lock.
                    drop(retired);
                    let pressured = budget.reserved_bytes() > CACHE_SOFT_LIMIT
                        || budget.available_bytes() < 64 * 1024 * 1024;
                    if pressured {
                        prewarm.clear();
                        display.reclaim(&mut display_work);
                        scheduler.reclaim_hidden();
                        if !pressure_reclaimed {
                            statistics.clear_cached_analysis();
                        }
                    }
                    pressure_reclaimed = pressured;
                    if !allow_prewarm {
                        prewarm.clear();
                    }
                    let cache_hit = cached.is_some();
                    let mut completion = if let Some((slot, request, result)) = cached {
                        let mut result = result.with_view(request.id, request.view);
                        // Promoted foreground statistics are no longer speculative.
                        // Existing geometry still owns its original child leases.
                        result.byte_budget = Some(budget.clone());
                        let result = Arc::new(result);
                        Some((slot, request, Ok(result)))
                    } else {
                        scheduler.step_completion(&cancelled)
                    };
                    if allow_prewarm && !pressured {
                        if let Some((_, request, Ok(_))) = &completion {
                            prewarm.observe(request);
                        }
                        if completion.is_none()
                            && scheduler.is_idle()
                            && !display.pending(&display_work)
                        {
                            prewarm.step(&capture_priority);
                        }
                    }
                    // Optional display work yields to active acquisition analysis.
                    if allow_prewarm || scheduler.is_idle() {
                        display.step(&mut display_work);
                    }
                    let mut preview = scheduler.take_preview();
                    let mut statistics_job = None;
                    if completion.as_ref().is_some_and(|(_, _, answer)| {
                        answer
                            .as_ref()
                            .is_ok_and(|result| result.stage == ChartStage::Geometry)
                    }) {
                        let (slot, _, answer) = completion.take().unwrap();
                        let result = answer.unwrap();
                        statistics_job = Some((slot, revisions[slot], result.clone()));
                        if preview
                            .as_ref()
                            .is_none_or(|(_, preview)| preview.request.id <= result.request.id)
                        {
                            preview = Some((slot, result));
                        }
                    }
                    if let Some((_, _, Ok(result))) = &completion {
                        published.push(result.clone());
                    }
                    if let Some((_, result)) = &preview {
                        published.push(result.clone());
                    }
                    let notify = completion.is_some() || preview.is_some();
                    let mut retired_answer = None;
                    let mut retired_preview = None;
                    let mut state = mailbox.0.lock().expect("chart mailbox");
                    state.report.scheduling_turns += 1;
                    state.report.prewarm_bytes = prewarm.reserved_bytes();
                    state.report.prewarm_hits += u64::from(cache_hit);
                    state.report.display_bytes = display.reserved_bytes();
                    state.report.display_builds = display_work.completed;
                    state.report.display_max_step_us = display_work.max_step_us;
                    state.report.active_requests = 0;
                    state.report.view_steps = scheduler.report().steps;
                    state.report.view_completions = scheduler.report().completed;
                    state.report.max_step_us = scheduler.report().max_step_us;
                    state.report.max_assembly_us = scheduler.report().max_assembly_us;
                    (state.report.cached_value_bytes, state.report.cached_engines) =
                        scheduler.cached_values();
                    state.report.peak_cached_value_bytes = state
                        .report
                        .peak_cached_value_bytes
                        .max(state.report.cached_value_bytes.iter().sum());
                    state.report.pending_requests = scheduler.pending_count()
                        + state
                            .demands
                            .iter()
                            .enumerate()
                            .filter(|(slot, demand)| {
                                state.schedule.includes(*slot) && demand.pending.is_some()
                            })
                            .count();
                    if let Some((slot, request, answer)) = completion {
                        state.report.processed_targets += 1;
                        let demand = &mut state.demands[slot];
                        if !cancelled.load(Ordering::Acquire)
                            && revisions[slot] == demand.revision
                            && demand.target.as_ref().is_some_and(|target| {
                                same_presentation(&request, target)
                                    && (answer.is_ok() || request.id == target.id)
                            })
                        {
                            if answer.is_ok()
                                && demand.preview.as_ref().is_some_and(|preview| {
                                    preview
                                        .as_ref()
                                        .is_ok_and(|preview| preview.request.id <= request.id)
                                })
                            {
                                retired_preview = demand.preview.take();
                            }
                            retired_answer = demand.result.replace(answer);
                        } else {
                            state.report.discarded_targets += 1;
                        }
                    }
                    if let Some((slot, result)) = preview {
                        let demand = &mut state.demands[slot];
                        if revisions[slot] == demand.revision
                            && demand
                                .target
                                .as_ref()
                                .is_some_and(|t| result.eligible_for(t))
                            && demand.result.as_ref().is_none_or(|answer| {
                                !answer
                                    .as_ref()
                                    .is_ok_and(|complete| complete.request.id >= result.request.id)
                            })
                        {
                            retired_preview = demand.preview.replace(Ok(result));
                        }
                    }
                    drop(state);
                    if notify {
                        updates.notify();
                    }
                    if let Some((slot, revision, result)) = statistics_job {
                        let state = mailbox.0.lock().expect("chart mailbox");
                        let demand = &state.demands[slot];
                        if demand.revision == revision
                            && demand.target.as_ref().is_some_and(|target| {
                                target.id == result.request.id
                                    && target.prefix.phase != CapturePhase::Collecting
                            })
                        {
                            statistics.submit(slot, revision, result);
                        }
                    }
                    drop(retired_answer);
                    drop(retired_preview);
                }
                if let Some(error) = priority.set_active(false) {
                    eprintln!("chart worker thread priority restore failed: {error}");
                }
            })
        };
        Self {
            display,
            budget,
            capture_budget,
            capture_priority,
            updates,
            statistics,
            mailbox,
            cancelled,
            thread: Some(thread),
        }
    }

    pub(crate) fn display_service(&self) -> Arc<lod::Service> {
        self.display.clone()
    }

    pub fn submit(&self, request: ChartRequest) -> Result<(), String> {
        self.submit_for(0, request)
    }

    pub(crate) fn set_schedule(&self, schedule: trial::DemandSchedule) {
        let mut state = self.mailbox.0.lock().expect("chart mailbox");
        if state.schedule != schedule {
            state.schedule = schedule;
            self.mailbox.1.notify_one();
        }
    }

    pub fn submit_for(&self, owner: u64, request: ChartRequest) -> Result<(), String> {
        self.submit_view(owner, 0, request)
    }

    pub fn submit_view(
        &self,
        owner: u64,
        slot: usize,
        request: ChartRequest,
    ) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err("chart worker cancelled".into());
        }
        match request.view {
            ViewMode::Follow { window_ms } if !window_ms.is_finite() || window_ms <= 0.0 => {
                return Err("invalid follow window".into());
            }
            ViewMode::Fixed(view)
                if !view.width.is_finite()
                    || view.width <= 0.0
                    || !view.height.is_finite()
                    || view.height <= 0.0 =>
            {
                return Err("invalid fixed viewport".into());
            }
            _ => {}
        }
        let mut state = self.mailbox.0.lock().expect("chart mailbox");
        let demand = state
            .demands
            .get_mut(slot)
            .ok_or("chart view admission limit")?;
        if let Some(target) = &demand.target {
            if request.id <= target.id {
                return Err("regressed chart request".into());
            }
            if request.source_version < target.source_version
                || (request.source_version == target.source_version
                    && request.prefix.generation < target.prefix.generation)
            {
                return Err("old chart generation".into());
            }
            if request.source_version == target.source_version
                && request.prefix.generation == target.prefix.generation
                && request.prefix.received_sequence < target.prefix.received_sequence
            {
                return Err("regressed chart prefix".into());
            }
        }
        if request.prefix.phase == CapturePhase::Collecting
            || self.capture_priority.load(Ordering::Acquire)
        {
            self.statistics.suspend();
        } else {
            self.statistics.resume();
            self.statistics.cancel(slot);
        }
        let merged = demand.pending.is_some();
        let retired_answer = if demand.result.as_ref().is_some_and(|answer| {
            demand.owner != owner || answer.as_ref().is_ok_and(|r| !r.eligible_for(&request))
        }) {
            demand.result.take()
        } else {
            None
        };
        let retired_preview = if demand.preview.as_ref().is_some_and(|answer| {
            demand.owner != owner || answer.as_ref().is_ok_and(|r| !r.eligible_for(&request))
        }) {
            demand.preview.take()
        } else {
            None
        };
        if demand.owner != owner {
            demand.revision += 1;
            demand.presented = None;
        }
        demand.target = Some(request.clone());
        demand.owner = owner;
        demand.pending = Some(request);
        state.report.merged_targets += u64::from(merged);
        state.report.pending_requests =
            state.demands.iter().filter(|d| d.pending.is_some()).count();
        self.mailbox.1.notify_one();
        drop(state);
        drop(retired_answer);
        drop(retired_preview);
        Ok(())
    }

    /// Retire one view without stopping the application worker.
    pub fn remove_view(&self, slot: usize) {
        let mut state = self.mailbox.0.lock().expect("chart mailbox");
        if slot < trial::MAX_DEMANDS {
            self.statistics.retire(slot);
        }
        let retired = if let Some(demand) = state.demands.get_mut(slot) {
            let revision = demand.revision + 1;
            Some(std::mem::replace(
                demand,
                DemandMailbox {
                    revision,
                    ..Default::default()
                },
            ))
        } else {
            None
        };
        state.report.pending_requests = state
            .demands
            .iter()
            .filter(|demand| demand.pending.is_some())
            .count();
        self.mailbox.1.notify_one();
        drop(state);
        drop(retired);
    }

    pub fn take_result(&self) -> Option<Result<Arc<ChartResult>, String>> {
        self.take_completion().map(|(_, answer)| answer)
    }

    /// The owner is captured when submitted, including for failed computation.
    pub fn take_completion(&self) -> Option<(u64, ChartAnswer)> {
        self.take_view_completion(0)
    }

    pub fn take_view_completion(&self, slot: usize) -> Option<(u64, ChartAnswer)> {
        let mut state = self.mailbox.0.lock().expect("chart mailbox");
        let demand = state.demands.get_mut(slot)?;
        Some((demand.owner, demand.result.take()?))
    }

    /// UI-only progressive channel. Existing completion APIs remain full-result only.
    pub fn take_view_update(&self, slot: usize) -> Option<(u64, ChartAnswer)> {
        let mut state = self.mailbox.0.lock().expect("chart mailbox");
        let demand = state.demands.get_mut(slot)?;
        let complete = demand.result.take();
        let preview = demand.preview.take();
        let (answer, retired) = match (complete, preview) {
            (Some(Err(error)), Some(Ok(preview))) => {
                // A failed trend/statistic must not consume the only valid base
                // publication. Deliver it first; the next poll exposes the error.
                demand.result = Some(Err(error));
                (Ok(preview), None)
            }
            (Some(Ok(complete)), Some(Ok(preview))) => {
                if preview.publication_version() > complete.publication_version() {
                    (Ok(preview), Some(Ok(complete)))
                } else {
                    (Ok(complete), Some(Ok(preview)))
                }
            }
            (Some(answer), preview) => (answer, preview),
            (None, Some(preview)) => (preview, None),
            (None, None) => return None,
        };
        let stale = if let Ok(result) = &answer {
            let version = result.publication_version();
            if demand.presented.is_some_and(|previous| previous >= version) {
                true
            } else {
                demand.presented = Some(version);
                false
            }
        } else {
            false
        };
        let owner = demand.owner;
        drop(state);
        drop(retired);
        if stale { None } else { Some((owner, answer)) }
    }

    pub(crate) fn available_bytes(&self) -> usize {
        self.capture_budget.available_bytes()
    }

    pub(crate) fn available_chart_bytes(&self) -> usize {
        self.budget.available_bytes()
    }

    pub(crate) fn cache_pressure(&self) -> bool {
        self.budget.reserved_bytes() > CACHE_SOFT_LIMIT
            || self.budget.available_bytes() < 64 * 1024 * 1024
    }

    /// Runtime capture state, including minimized/hidden chart windows, owns
    /// this policy. A frozen imported chart cannot disable capture protection.
    pub fn set_capture_priority(&self, collecting: bool) {
        if self.capture_priority.swap(collecting, Ordering::AcqRel) != collecting {
            self.budget
                .set_parent_headroom(if collecting { CAPTURE_HEADROOM } else { 0 });
            if collecting {
                self.statistics.suspend();
            } else {
                self.statistics.resume();
            }
            self.mailbox.0.lock().expect("chart mailbox").reclaim = true;
            self.mailbox.1.notify_one();
        }
    }

    pub(crate) fn updates(&self) -> Arc<UpdateSignal> {
        self.updates.clone()
    }

    #[cfg(test)]
    fn set_view_quota(&self, slot: usize, quota: usize) {
        self.mailbox.0.lock().unwrap().demands[slot].quota = quota;
    }

    pub fn report(&self) -> SchedulerReport {
        self.mailbox.0.lock().expect("chart mailbox").report
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.statistics.stop();
        self.mailbox.1.notify_all();
    }
    pub fn shutdown(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.take()
            && let Err(error) = thread.join()
        {
            eprintln!("chart worker panicked: {error:?}");
        }
        if let Some(statistics) = Arc::get_mut(&mut self.statistics) {
            statistics.shutdown();
        }
    }
}

impl Drop for ChartWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn same_presentation(a: &ChartRequest, b: &ChartRequest) -> bool {
    a.source_version == b.source_version
        && a.prefix.generation == b.prefix.generation
        && a.prefix.datasets.len() == b.prefix.datasets.len()
        && a.prefix
            .datasets
            .iter()
            .zip(&b.prefix.datasets)
            .all(|((ka, sa), (kb, sb))| ka == kb && sa.generation() == sb.generation())
        && a.parameters == b.parameters
        && a.dataset_cpi == b.dataset_cpi
        && a.secondary_metric == b.secondary_metric
        && a.kind == b.kind
        && a.view == b.view
        && a.analysis == b.analysis
}

fn padded_axis(
    origin: clicksync_chart::Coordinate,
    minimum: f64,
    maximum: f64,
    span: f64,
    padding: f64,
) -> (clicksync_chart::Coordinate, f64) {
    let start = shifted(origin, minimum - span * padding);
    // Integer and tick origins quantize padding; cover the upper bound after that shift.
    let extent =
        (span * (1.0 + 2.0 * padding)).max(origin.relative_to(start) + maximum + span * padding);
    (start, extent)
}

fn shifted(coordinate: clicksync_chart::Coordinate, offset: f64) -> clicksync_chart::Coordinate {
    use clicksync_chart::Coordinate;
    match coordinate {
        Coordinate::Integer(value) => {
            Coordinate::Integer(value.saturating_add(offset.floor() as i64))
        }
        Coordinate::Time { ticks, frequency } => Coordinate::Time {
            ticks: (ticks as i128 + (offset * frequency as f64 / 1000.0).floor() as i128)
                .clamp(0, u64::MAX as i128) as u64,
            frequency,
        },
        Coordinate::Scalar(value) => Coordinate::Scalar(value + offset),
    }
}

type EngineIdentity = (
    u64,
    u64,
    Vec<(u32, u64)>,
    ChartParameters,
    Vec<(u32, Option<f64>)>,
    Option<clicksync_chart::Metric>,
    PlotKind,
);
type CachedDataset = (
    u32,
    ChartEngine,
    Option<Arc<PreparedScene>>,
    Option<Arc<clicksync_chart::query::hit::HitIndex>>,
);

#[derive(Default)]
struct EngineCache {
    identity: Option<EngineIdentity>,
    scene_leases: Vec<Arc<clicksync_core::BudgetReservation>>,
    trend_leases: Vec<Arc<clicksync_core::BudgetReservation>>,
    datasets: Vec<CachedDataset>,
    secondary: Vec<(u32, SecondaryCache)>,
    trends: Vec<((u32, clicksync_chart::Metric), SecondaryCache)>,
    bounds: std::collections::HashMap<u32, bounds::BoundsCache>,
    preview_bounds: std::collections::HashMap<u32, bounds::BoundsCache>,
    analysis_scenes: std::collections::HashMap<u32, AnalysisCache>,
    statistics: std::collections::HashMap<u32, CachedStatistics>,
    gaps: statistics_worker::GapCache,
}

struct CachedStatistics {
    version: clicksync_chart::DataVersion,
    range: Option<(f64, f64)>,
    summary: Arc<clicksync_chart::analysis::detail::DetailStatistics>,
}

struct SecondaryCache {
    engine: ChartEngine,
    scene: Option<PreparedScene>,
    tagged: Vec<Arc<clicksync_chart::gpu::PreparedBlock>>,
}

impl SecondaryCache {
    fn new(parameters: ChartParameters) -> Result<Self, String> {
        Ok(Self {
            engine: ChartEngine::new(parameters, GEOMETRY_BLOCK).map_err(|e| e.to_string())?,
            scene: None,
            tagged: Vec::new(),
        })
    }

    fn scene(
        &mut self,
        kind: PlotKind,
        tag: u32,
    ) -> Result<Vec<Arc<clicksync_chart::gpu::PreparedBlock>>, String> {
        if let Some(scene) = &self.scene
            && scene.state == *self.engine.state()
            && scene.blocks.len() == self.tagged.len()
            && self.tagged.first().is_none_or(|block| block.key.kind == kind as u32 | tag)
        {
            return Ok(self.tagged.clone());
        }
        let scene = PreparedScene::from_engine_reusing(&self.engine, kind, self.scene.as_ref())
            .map_err(|e| e.to_string())?;
        let tagged = scene
            .blocks
            .iter()
            .map(|block| {
                let mut key = block.key;
                key.kind |= tag;
                self.tagged
                    .get(block.key.id)
                    .filter(|old| {
                        old.key == key
                            && old.content_version == block.content_version
                            && old.origin == block.origin
                    })
                    .cloned()
                    .unwrap_or_else(|| {
                        let mut copy = (**block).clone();
                        copy.key = key;
                        Arc::new(copy)
                    })
            })
            .collect::<Vec<_>>();
        self.scene = Some(scene);
        self.tagged = tagged.clone();
        Ok(tagged)
    }
}

impl EngineCache {
    fn append_trends(
        &mut self,
        request: &ChartRequest,
        datasets: &mut [DatasetChart],
        valid: &impl Fn() -> bool,
    ) -> Result<(), String> {
        let Some(analysis) = &request.analysis else {
            return Ok(());
        };
        for dataset in datasets {
            if !valid() {
                return Err("chart target superseded".into());
            }
            let snapshot = &request
                .prefix
                .datasets
                .iter()
                .find(|(key, _)| *key == dataset.device_key)
                .ok_or("trend dataset missing")?
                .1;
            for (side, metric) in request.trend_metrics().enumerate() {
                let (_, cached) = self
                    .trends
                    .iter_mut()
                    .find(|((key, kind), _)| *key == dataset.device_key && *kind == metric)
                    .ok_or("missing prepared trend")?;
                let prefix = fixed(dataset.device_key, &snapshot, request.prefix.complete);
                let work = settle_prefix(&mut cached.engine, prefix, request.prefix.phase,
                    snapshot.status())?;
                add_work(&mut dataset.work, &work);
                let mut blocks =
                    cached.scene(PlotKind::Lines, (1 << 17) | ((side as u32) << 16))?;
                if let Some((start, end)) = analysis.range {
                    for (block, geometry) in
                        blocks.iter_mut().zip(cached.engine.geometry().blocks())
                    {
                        let selected = |sample: &clicksync_chart::Sample| {
                            crate::product::performance_analysis::time_ms(
                                &snapshot,
                                sample.source_index,
                                request.parameters.time_basis
                                    == clicksync_chart::TimeBasis::Logical,
                            )
                            .is_some_and(|time| time >= start && time <= end)
                        };
                        let local = |sample: clicksync_chart::Sample| {
                            [
                                sample.point.x.relative_to(block.origin.x) as f32,
                                sample.point.y.relative_to(block.origin.y) as f32,
                            ]
                        };
                        let instances = clicksync_chart::gpu::PreparedInstances::try_build(
                            geometry.samples.len(),
                            geometry.allocation.as_ref().map(|lease| lease.budget()),
                            |instances| {
                                instances.extend(
                                    geometry
                                        .segments()
                                        .filter(|(a, b)| selected(a) && selected(b))
                                        .map(|(a, b)| {
                                            clicksync_chart::gpu::Instance::line(local(a), local(b))
                                        }),
                                )
                            },
                        )
                        .map_err(|error| error.to_string())?;
                        let filtered = Arc::make_mut(block);
                        filtered.instances = instances;
                        filtered.content_version = request.id;
                    }
                }
                Arc::make_mut(&mut dataset.scene).blocks.extend(blocks);
            }
        }
        Ok(())
    }

    fn analyze(
        &mut self,
        request: ChartRequest,
        cancelled: &AtomicBool,
        byte_budget: Option<&Arc<clicksync_core::SharedByteBudget>>,
        stage: ChartStage,
    ) -> Result<ChartResult, String> {
        let identity = (
            request.source_version,
            request.prefix.generation,
            request
                .prefix
                .datasets
                .iter()
                .map(|(key, snapshot)| (*key, snapshot.generation()))
                .collect(),
            request.parameters.clone(),
            request.dataset_cpi.clone(),
            request.secondary_metric,
            request.kind,
        );
        if self.identity.as_ref() != Some(&identity) {
            self.scene_leases.clear();
            self.trend_leases.clear();
            self.datasets.clear();
            self.secondary.clear();
            self.trends.clear();
            self.bounds.clear();
            self.preview_bounds.clear();
            self.analysis_scenes.clear();
            self.statistics.clear();
            self.gaps.clear();
            self.identity = Some(identity);
        }
        let frozen = stage == ChartStage::Complete
            && matches!(
                request.prefix.phase,
                CapturePhase::Paused | CapturePhase::Stopped | CapturePhase::Faulted
            );
        if !frozen { self.gaps.clear(); }
        // CooperativeTrial owns target compatibility and immutable-prefix
        // publication. A private fake mailbox cannot observe supersession.
        let valid = || !cancelled.load(Ordering::Acquire);
        let mut datasets = Vec::with_capacity(request.prefix.datasets.len());
        for (key, snapshot) in &request.prefix.datasets {
            if !self.datasets.iter().any(|(id, _, _, _)| id == key) {
                self.datasets.push((
                    *key,
                    ChartEngine::new(request.parameters_for(*key), GEOMETRY_BLOCK)
                        .map_err(|e| e.to_string())?,
                    None,
                    None,
                ));
            }
            let (_, engine, previous, previous_hit) = self
                .datasets
                .iter_mut()
                .find(|(id, _, _, _)| id == key)
                .unwrap();
            let prefix = fixed(*key, snapshot, request.prefix.complete);
            let mut end = engine.state().processed_end;
            let mut work = clicksync_chart::Work::default();
            while end < prefix.len() {
                if !valid() {
                    return Err("chart target superseded".into());
                }
                end = (end + ANALYSIS_BLOCK).min(prefix.len());
                let delta = engine
                    .advance(prefix.with_end(end).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
                add_work(&mut work, &delta.work);
            }
            if !valid() {
                return Err("chart target superseded".into());
            }
            let settled = settle_prefix(engine, prefix, request.prefix.phase, snapshot.status())?;
            add_work(&mut work, &settled);
            let prepared = request.secondary_metric.is_none()
                && previous.as_ref().is_some_and(|scene| scene.state == *engine.state())
                && previous_hit.is_some();
            let mut scene = if prepared {
                None
            } else {
                Some(PreparedScene::from_engine_reusing(engine, request.kind, previous.as_deref())
                    .map_err(|e| e.to_string())?)
            };
            let mut geometry = engine.geometry().blocks().to_vec();
            if let Some(metric) = request.secondary_metric {
                if !self.secondary.iter().any(|(id, _)| id == key) {
                    let mut parameters = request.parameters_for(*key);
                    parameters.metric = metric;
                    self.secondary
                        .push((*key, SecondaryCache::new(parameters)?));
                }
                let (_, cached) = self.secondary.iter_mut().find(|(id, _)| id == key).unwrap();
                let secondary = &mut cached.engine;
                let mut end = secondary.state().processed_end;
                while end < prefix.len() {
                    if !valid() {
                        return Err("chart target superseded".into());
                    }
                    end = (end + ANALYSIS_BLOCK).min(prefix.len());
                    let delta = secondary
                        .advance(prefix.with_end(end).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                    add_work(&mut work, &delta.work);
                }
                if !valid() {
                    return Err("chart target superseded".into());
                }
                let settled = settle_prefix(secondary, prefix, request.prefix.phase, snapshot.status())?;
                add_work(&mut work, &settled);
                geometry.extend(secondary.geometry().blocks().iter().cloned());
                scene.as_mut().unwrap().blocks.extend(cached.scene(request.kind, 1 << 16)?);
            }
            let scene = if let Some(scene) = scene { Arc::new(scene) } else { previous.as_ref().unwrap().clone() };
            *previous = Some(scene.clone());
            let hit_index = if prepared {
                previous_hit.as_ref().unwrap().clone()
            } else {
                Arc::new(
                    clicksync_chart::query::hit::HitIndex::try_prepare(
                        &geometry,
                        previous_hit.as_deref(),
                    )
                    .map_err(|e| e.to_string())?,
                )
            };
            *previous_hit = Some(hit_index.clone());
            datasets.push(DatasetChart {
                device_key: *key,
                scene,
                work,
                geometry,
                hit_index,
                histogram: engine.histogram().map_or_else(Vec::new, |h| h.bins()),
                histogram_layout: engine.histogram().and_then(|h| h.layout),
                histogram_extent: engine.histogram().and_then(|h| h.extent),
                plot_origin: clicksync_chart::Point {
                    x: clicksync_chart::Coordinate::Scalar(0.0),
                    y: clicksync_chart::Coordinate::Scalar(0.0),
                },
                plot_bounds: [0.0; 4],
                value_band: None,
                follow_band: None,
                bounds_work: BoundsWork::default(),
                gaps: None,
                statistics: None,
                histogram_statistics: None,
                link_index: None,
                exact_primary: engine.geometry().blocks().to_vec(),
                exact_secondary: self
                    .secondary
                    .iter()
                    .find(|(id, _)| id == key)
                    .map_or_else(Vec::new, |(_, cached)| {
                        cached.engine.geometry().blocks().to_vec()
                    }),
            });
        }
        if let Some(analysis) = &request.analysis {
            for dataset in &mut datasets {
                let snapshot = request
                    .prefix
                    .datasets
                    .iter()
                    .find(|(key, _)| *key == dataset.device_key)
                    .unwrap()
                    .1
                    .clone();
                let reuse = analysis.range.is_none()
                    && match request.kind {
                        PlotKind::Trajectory | PlotKind::Histogram => true,
                        PlotKind::Points => !analysis.options.lines && !analysis.options.stems,
                        PlotKind::Lines => analysis.options.lines && !analysis.options.stems,
                        PlotKind::Stems => false,
                    };
                if !reuse {
                    let cache = self.analysis_scenes.entry(dataset.device_key).or_default();
                    let (geometry, scene) =
                        analysis_scene(dataset, &snapshot, &request, analysis, cache)?;
                    dataset.geometry = geometry;
                    dataset.scene = Arc::new(scene);
                    dataset.set_histogram(Default::default());
                    // Adding stems/lines does not alter unfiltered samples.
                    // Retain the complete exact index, including its directory.
                    if analysis.range.is_some() {
                        dataset.hit_index = Arc::new(
                            clicksync_chart::query::hit::HitIndex::try_prepare(
                                &dataset.geometry,
                                cache.hit.as_deref().or(Some(dataset.hit_index.as_ref())),
                            )
                            .map_err(|e| e.to_string())?,
                        );
                    }
                    cache.hit = Some(dataset.hit_index.clone());
                }
            }
        }
        if request.kind == PlotKind::Histogram
            && (datasets.len() > 1 || request.analysis.as_ref().is_some_and(|a| a.range.is_some()))
        {
            // Resolve shared edges once, after every group has its final selected samples.
            let inputs: Vec<_> = datasets.iter()
                .map(|d| (d.scene.state.clone(), d.geometry.clone())).collect();
            let scenes = PreparedScene::comparison_histograms(
                request.parameters.metric,
                request.parameters.histogram.ok_or("missing histogram parameters")?,
                &inputs,
            ).map_err(|e| e.to_string())?;
            for (dataset, (scene, data)) in datasets.iter_mut().zip(scenes) {
                dataset.scene = Arc::new(scene);
                dataset.set_histogram(data);
            }
        }
        if stage != ChartStage::Base {
            self.append_trends(&request, &mut datasets, &valid)?;
        }
        // Measure only the final scene: measuring the base first evicts every
        // stable trend block, forcing a full-history rescan on each live prefix.
        for dataset in &mut datasets {
            (
                dataset.plot_origin,
                dataset.plot_bounds,
                dataset.bounds_work,
            ) = (if stage == ChartStage::Base {
                &mut self.preview_bounds
            } else {
                &mut self.bounds
            })
            .entry(dataset.device_key)
            .or_default()
            .measure(&dataset.scene, &valid)?;
        }
        if !matches!(request.kind, PlotKind::Histogram | PlotKind::Trajectory) {
            let window = if let ViewMode::Follow { window_ms } = request.view {
                let origin = datasets.first().map(|d| d.plot_origin.x);
                origin.map(|origin| {
                    let end = datasets.iter().fold(0.0_f64, |end, d| {
                        end.max(d.plot_origin.x.relative_to(origin) + d.plot_bounds[1])
                    });
                    let start = shifted(origin, end - window_ms);
                    (start, origin.relative_to(start) + end)
                })
            } else {
                None
            };
            for dataset in &mut datasets {
                if !valid() {
                    return Err("chart target superseded".into());
                }
                let ordered = |index| dataset.hit_index.is_x_ordered(index);
                dataset.value_band = bounds::value_band(&dataset.geometry, None, ordered);
                if let ViewMode::Follow { window_ms } = request.view {
                    dataset.follow_band = Some((
                        window_ms,
                        bounds::value_band(&dataset.geometry, window, ordered),
                    ));
                }
            }
        }
        if request.analysis.is_some() && stage != ChartStage::Complete {
            for dataset in &mut datasets {
                dataset.link_index = Some(Arc::new(link::LinkIndex::preview(dataset)));
            }
        }
        let complete_statistics = request.analysis.is_some() && frozen;
        let mut result = ChartResult {
            request,
            datasets,
            byte_budget: byte_budget.cloned(),
            managed: Vec::new(),
            stage,
            trend: None,
        };
        if complete_statistics {
            let range = result.request.analysis.as_ref().and_then(|a| a.range);
            for dataset in &mut result.datasets {
                let version = dataset.scene.state.data_version.unwrap();
                dataset.statistics = self.statistics.get(&dataset.device_key)
                    .filter(|cached| cached.version == version && cached.range == range)
                    .map(|cached| cached.summary.clone());
            }
            statistics_worker::populate(&mut result, cancelled, &mut Vec::new(), &mut self.gaps)?;
            for dataset in &result.datasets {
                self.statistics.insert(dataset.device_key, CachedStatistics {
                    version: dataset.scene.state.data_version.unwrap(), range,
                    summary: dataset.statistics.as_ref().unwrap().clone(),
                });
            }
        }
        Ok(result)
    }
}

type AnalysisScene = (
    Vec<Arc<clicksync_chart::GeometryBlock>>,
    PreparedScene,
);

type AnalysisIdentity = (Option<(f64, f64)>, bool, bool);

#[derive(Clone)]
struct AnalysisBlock {
    original: Arc<clicksync_chart::GeometryBlock>,
    geometry: Option<Arc<clicksync_chart::GeometryBlock>>,
    prepared: Option<Arc<clicksync_chart::gpu::PreparedBlock>>,
}

#[derive(Default)]
struct AnalysisCache {
    identity: Option<AnalysisIdentity>,
    blocks: std::collections::HashMap<usize, AnalysisBlock>,
    hit: Option<Arc<clicksync_chart::query::hit::HitIndex>>,
}

fn prepare_analysis_block(
    original: &Arc<clicksync_chart::GeometryBlock>,
    snapshot: &SessionSnapshot,
    request: &ChartRequest,
    analysis: &crate::product::performance_analysis::PlotAnalysis,
    state: &clicksync_chart::ChartState,
    secondary: bool,
    geometry_id: usize,
    block_id: usize,
) -> Result<AnalysisBlock, String> {
    use clicksync_chart::gpu::{BlockKey, Instance, PreparedBlock};
    use clicksync_chart::{Coordinate, GeometryBlock};
    let logical = request.parameters.time_basis == clicksync_chart::TimeBasis::Logical;
    let selected = |sample: &clicksync_chart::Sample| {
        analysis.range.is_none_or(|(start, end)| {
            crate::product::performance_analysis::time_ms(snapshot, sample.source_index, logical)
                .is_some_and(|time| time >= start && time <= end)
        })
    };
    let budget = original.allocation.as_ref().map(|lease| lease.budget());
    let mut filtered = Vec::new();
    let mut filtered_allocation = None;
    if analysis.range.is_some() {
        let count = original
            .samples
            .iter()
            .filter(|sample| selected(sample))
            .count();
        if count > 0 {
            let bytes = count * (std::mem::size_of::<clicksync_chart::Sample>() + 16)
                + std::mem::size_of::<GeometryBlock>()
                + 16;
            filtered_allocation = budget
                .map(|budget| budget.try_reserve(bytes).map(Arc::new))
                .transpose()
                .map_err(|error| error.to_string())?;
            filtered
                .try_reserve_exact(count)
                .map_err(|error| error.to_string())?;
        }
        for sample in &original.samples {
            if selected(sample) {
                filtered.push(*sample);
            }
        }
    }
    if analysis.range.is_some() && filtered.is_empty() {
        return Ok(AnalysisBlock {
            original: original.clone(), geometry: None, prepared: None,
        });
    }
    let origin = original.origin;
    let block = if analysis.range.is_none() {
        original.clone()
    } else {
        let relative_points: Vec<_> = filtered
            .iter()
            .map(|sample| {
                [
                    sample.point.x.relative_to(origin.x),
                    sample.point.y.relative_to(origin.y),
                ]
            })
            .collect();
        let mut bounds = [0.0_f64; 4];
        for p in &relative_points {
            bounds[0] = bounds[0].min(p[0]);
            bounds[1] = bounds[1].max(p[0]);
            bounds[2] = bounds[2].min(p[1]);
            bounds[3] = bounds[3].max(p[1]);
        }
        let connector = original.connector.filter(|sample| {
            selected(sample) && filtered[0].source_index == original.samples[0].source_index
        });
        Arc::new(GeometryBlock {
            id: geometry_id,
            content_version: request.id,
            source_range: filtered.first().unwrap().source_index
                ..filtered.last().unwrap().source_index + 1,
            origin,
            connector,
            samples: filtered,
            relative_points,
            bounds,
            allocation: filtered_allocation,
        })
    };
    let mut prepared = None;
    if request.kind != PlotKind::Histogram {
        let layers =
            usize::from(analysis.options.stems && request.kind != PlotKind::Trajectory)
                + usize::from(request.kind != PlotKind::Trajectory && analysis.options.lines)
                + usize::from(
                    request.kind == PlotKind::Trajectory
                        || !analysis.options.lines
                        || request.kind == PlotKind::Points,
                );
        let instances = clicksync_chart::gpu::PreparedInstances::try_build(
            block.samples.len() * layers,
            budget,
            |instances| {
                let local = |sample: &clicksync_chart::Sample| {
                    [
                        sample.point.x.relative_to(origin.x) as f32,
                        sample.point.y.relative_to(origin.y) as f32,
                    ]
                };
                if analysis.options.stems && request.kind != PlotKind::Trajectory {
                    instances.extend(block.samples.iter().map(|sample| {
                        let p = local(sample);
                        Instance::stem(
                            [p[0], Coordinate::Scalar(0.0).relative_to(origin.y) as f32],
                            p,
                        )
                    }));
                }
                if request.kind != PlotKind::Trajectory && analysis.options.lines {
                    instances.extend(
                        original
                            .segments()
                            .filter(|(a, b)| selected(a) && selected(b))
                            .map(|(a, b)| {
                                if request.kind == PlotKind::Points {
                                    Instance::connector(local(&a), local(&b))
                                } else {
                                    Instance::line(local(&a), local(&b))
                                }
                            }),
                    );
                }
                if request.kind == PlotKind::Trajectory
                    || !analysis.options.lines
                    || request.kind == PlotKind::Points
                {
                    instances.extend(block.samples.iter().map(|sample| {
                        let p = local(sample);
                        Instance::point(p[0], p[1])
                    }));
                }
            },
        )
        .map_err(|error| error.to_string())?;
        let version = state.data_version.ok_or("missing analysis version")?;
        let prepared_block = Arc::new(PreparedBlock {
            key: BlockKey {
                dataset: version.dataset.0,
                generation: version.generation,
                parameters: state.parameter_version,
                kind: request.kind as u32
                    | if secondary { 1 << 16 } else { 0 }
                    | if request.kind == PlotKind::Trajectory {
                        1 << 18
                    } else {
                        0
                    },
                id: block_id,
            },
            content_version: request.id,
            origin,
            instances,
        });
        prepared = Some(prepared_block);
    }
    Ok(AnalysisBlock { original: original.clone(), geometry: Some(block), prepared })
}

fn analysis_scene(
    dataset: &DatasetChart,
    snapshot: &SessionSnapshot,
    request: &ChartRequest,
    analysis: &crate::product::performance_analysis::PlotAnalysis,
    cache: &mut AnalysisCache,
) -> Result<AnalysisScene, String> {
    if request.kind == PlotKind::Trajectory && analysis.range.is_none() {
        return Ok((
            dataset.geometry.clone(),
            (*dataset.scene).clone(),
        ));
    }
    let identity = (
        analysis.range,
        analysis.options.lines,
        analysis.options.stems,
    );
    if cache.identity != Some(identity) {
        *cache = AnalysisCache {
            identity: Some(identity),
            ..Default::default()
        };
    }
    let mut previous = std::mem::take(&mut cache.blocks);
    let mut current = std::collections::HashMap::with_capacity(dataset.geometry.len());
    let mut geometry = Vec::new();
    let mut blocks = Vec::new();
    let primary_blocks = dataset
        .scene
        .blocks
        .iter()
        .filter(|block| block.key.kind & (1 << 16) == 0)
        .count();
    for (block_index, original) in dataset.geometry.iter().enumerate() {
        let secondary = block_index >= primary_blocks && request.secondary_metric.is_some();
        let pointer = Arc::as_ptr(original) as usize;
        if let Some(mut cached) = previous.remove(&pointer) {
            debug_assert!(Arc::ptr_eq(&cached.original, original));
            if let Some(geometry_block) = &cached.geometry {
                geometry.push(geometry_block.clone());
            }
            if let Some(prepared) = &mut cached.prepared {
                if prepared.key.id != blocks.len() {
                    let mut copy = (**prepared).clone();
                    copy.key.id = blocks.len();
                    *prepared = Arc::new(copy);
                }
                blocks.push(prepared.clone());
            }
            current.insert(pointer, cached);
            continue;
        }
        let cached = prepare_analysis_block(original, snapshot, request, analysis,
            &dataset.scene.state, secondary, geometry.len(), blocks.len())?;
        if let Some(block) = &cached.geometry { geometry.push(block.clone()); }
        if let Some(block) = &cached.prepared { blocks.push(block.clone()); }
        current.insert(pointer, cached);
    }
    cache.blocks = current; // one current input, never a cache of past ranges or styles
    if request.kind == PlotKind::Trajectory {
        let mut background = dataset.scene.blocks.clone();
        background.extend(blocks);
        blocks = background;
        geometry = dataset.geometry.clone();
    }
    let scene = PreparedScene { state: dataset.scene.state.clone(), blocks };
    scene.validate().map_err(|e| e.to_string())?;
    Ok((geometry, scene))
}

#[cfg(test)]
fn scene_bounds(scene: &PreparedScene) -> (clicksync_chart::Point, [f64; 4]) {
    use clicksync_chart::{Coordinate, Point};
    let origin = scene.blocks.first().map(|b| b.origin).unwrap_or(Point {
        x: Coordinate::Scalar(0.0),
        y: Coordinate::Scalar(0.0),
    });
    let mut bounds = [0.0_f64; 4];
    for block in &scene.blocks {
        let x = block.origin.x.relative_to(origin.x);
        let y = block.origin.y.relative_to(origin.y);
        for instance in &*block.instances {
            for p in [instance.a, instance.b] {
                bounds[0] = bounds[0].min(x + p[0] as f64);
                bounds[1] = bounds[1].max(x + p[0] as f64);
                bounds[2] = bounds[2].min(y + p[1] as f64);
                bounds[3] = bounds[3].max(y + p[1] as f64);
            }
        }
    }
    (origin, bounds)
}

// A cooperative producer already consumed this immutable prefix. Calling
// advance again solely to assemble a result would bump content_version and
// invalidate scene/index reuse despite no change to the input or geometry.
fn settle_prefix(engine: &mut ChartEngine, prefix: FixedPrefix<'_>,
    phase: CapturePhase, status: SessionStatus) -> Result<clicksync_chart::Work, String> {
    let finish = matches!(phase, CapturePhase::Stopped | CapturePhase::Faulted)
        && status == SessionStatus::Stopped;
    if engine.state().data_version == Some(prefix.version())
        && (!finish || engine.state().finished) {
        return Ok(Default::default());
    }
    let delta = if finish { engine.finish(prefix) } else { engine.advance(prefix) }
        .map_err(|e| e.to_string())?;
    Ok(delta.work)
}

fn add_work(total: &mut clicksync_chart::Work, next: &clicksync_chart::Work) {
    total.new_record_reads += next.new_record_reads;
    total.context_record_reads += next.context_record_reads;
    total.derived_evaluations += next.derived_evaluations;
    total.smoothing_evaluations += next.smoothing_evaluations;
    total.revisited_samples += next.revisited_samples;
    total.geometry_samples_written += next.geometry_samples_written;
    total.histogram_rebins += next.histogram_rebins;
    total.automatic_samples_sorted += next.automatic_samples_sorted;
}
