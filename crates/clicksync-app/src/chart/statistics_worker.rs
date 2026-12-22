//! One bounded auxiliary owner for immutable frozen-input work. Capture resume
//! cancels it; no mutable ChartEngine crosses this boundary.
use super::*;

/// One fixed-input gap cache per demand. Display-only changes and temporarily
/// disabled marks retain the index; input/parameter changes invalidate it.
#[derive(Default)]
pub(super) struct GapCache(Vec<CachedGap>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum GapLayer {
    TimeBands,
    TrajectorySteps,
}

struct CachedGap {
    source: u64,
    generation: u64,
    complete: bool,
    key: u32,
    snapshot: std::sync::Weak<SessionSnapshot>,
    parameters: ChartParameters,
    range: Option<(f64, f64)>,
    layer: GapLayer,
    index: Arc<gaps::GapIndex>,
}

impl GapCache {
    pub fn clear(&mut self) { self.0.clear(); }

    fn retain_for(&mut self, request: &ChartRequest) {
        let range = request.analysis.as_ref().and_then(|analysis| analysis.range);
        self.0.retain(|cached| {
            cached.source == request.source_version
                && cached.generation == request.prefix.generation
                && cached.complete == request.prefix.complete
                && cached.range == range
                && cached.parameters == request.parameters_for(cached.key)
                && request.prefix.datasets.iter().any(|(key, snapshot)| {
                    *key == cached.key && cached.snapshot.ptr_eq(&Arc::downgrade(snapshot))
                })
        });
    }

    fn index(
        &mut self,
        request: &ChartRequest,
        key: u32,
        snapshot: &Arc<SessionSnapshot>,
        layer: GapLayer,
        budget: Option<&Arc<clicksync_core::SharedByteBudget>>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Arc<gaps::GapIndex>, String> {
        if let Some(cached) = self.0.iter().find(|cached| cached.key == key && cached.layer == layer) {
            return Ok(cached.index.clone());
        }
        let parameters = request.parameters_for(key);
        let range = request.analysis.as_ref().and_then(|analysis| analysis.range);
        let bytes = snapshot.event_count().checked_mul(64).ok_or("gap capacity overflow")?;
        let lease = budget.map(|budget| budget.try_reserve(bytes)).transpose().map_err(|error| error.to_string())?;
        let index = Arc::new(match layer {
            GapLayer::TimeBands => {
                let marked = crate::product::performance_analysis::marked_report_gaps(
                    snapshot, parameters.time_basis, range, cancelled,
                ).map_err(|error| error.to_string())?;
                gaps::GapIndex::try_time(marked, lease, cancelled)?
            }
            GapLayer::TrajectorySteps => {
                gaps::GapIndex::try_trajectory(snapshot, parameters.time_basis, range, lease, cancelled)?
            }
        });
        self.0.push(CachedGap {
            source: request.source_version, generation: request.prefix.generation,
            complete: request.prefix.complete, key, snapshot: Arc::downgrade(snapshot),
            parameters, range, layer, index: index.clone(),
        });
        Ok(index)
    }
}

struct Job {
    slot: usize,
    revision: u64,
    result: Arc<ChartResult>,
    cancel: Arc<AtomicBool>,
    epoch: u64,
}

#[derive(Default)]
struct Queue {
    pending: [Option<Job>; trial::MAX_DEMANDS],
    active: [Option<Arc<AtomicBool>>; trial::MAX_DEMANDS],
    clear_caches: bool,
    clear_gaps: [bool; trial::MAX_DEMANDS],
    suspended: bool,
    epochs: [u64; trial::MAX_DEMANDS],
    closed: bool,
}

pub(super) struct StatisticsWorker {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl StatisticsWorker {
    pub fn spawn(mailbox: Arc<(Mutex<Mailbox>, Condvar)>, updates: Arc<UpdateSignal>) -> Self {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let shared = queue.clone();
        let thread = thread::Builder::new()
            .name("clicksync-chart-statistics".into())
            .spawn(move || {
                let mut retired: Vec<Arc<ChartResult>> = Vec::new();
                let mut gaps: [GapCache; trial::MAX_DEMANDS] = std::array::from_fn(|_| GapCache::default());
                let mut times: Vec<(
                    u64,
                    u32,
                    Arc<SessionSnapshot>,
                    clicksync_chart::TimeBasis,
                    Arc<link::TimeIndex>,
                )> = Vec::new();
                loop {
                    retired.retain(|result| Arc::strong_count(result) > 1);
                    let job = {
                        let mut state = shared.0.lock().expect("statistics queue");
                        if state.closed {
                            break;
                        }
                        if std::mem::take(&mut state.clear_caches) {
                            drop(state);
                            times.clear();
                            for cache in &mut gaps { cache.clear(); }
                            continue;
                        }
                        if state.clear_gaps.iter().any(|clear| *clear) {
                            let clear = std::mem::take(&mut state.clear_gaps);
                            drop(state);
                            for (cache, clear) in gaps.iter_mut().zip(clear) {
                                if clear { cache.clear(); }
                            }
                            continue;
                        }
                        if let Some(slot) = state.pending.iter().position(|job| {
                            job.as_ref()
                                .is_some_and(|job| job.cancel.load(Ordering::Acquire))
                        }) {
                            let cancelled = state.pending[slot].take();
                            drop(state);
                            drop(cancelled);
                            continue;
                        }
                        if let Some(slot) = state
                            .pending
                            .iter()
                            .position(Option::is_some)
                            .filter(|_| !state.suspended)
                        {
                            let job = state.pending[slot].take().unwrap();
                            state.active[slot] = Some(job.cancel.clone());
                            Some(job)
                        } else {
                            if retired.is_empty() {
                                drop(shared.1.wait(state).expect("statistics wake"));
                            } else {
                                // Reader Arc drops have no notification. Only
                                // retained results need periodic worker-side reaping.
                                drop(shared.1.wait_timeout(state, Duration::from_millis(50))
                                    .expect("statistics wake"));
                            }
                            None
                        }
                    };
                    let Some(job) = job else { continue };
                    // Reuse only the same source and immutable prefix, not merely
                    // a device id that may have been replaced after import/reset.
                    times.retain(|(source, key, snapshot, basis, _)| {
                        *source == job.result.request.source_version
                            && *basis == job.result.request.parameters.time_basis
                            && job
                                .result
                                .request
                                .prefix
                                .datasets
                                .iter()
                                .any(|(id, current)| id == key && Arc::ptr_eq(snapshot, current))
                    });
                    let answer = complete(&job.result, &job.cancel, &mut times, &mut gaps[job.slot]);
                    if job.cancel.load(Ordering::Acquire) { gaps[job.slot].clear(); }
                    {
                        let mut state = shared.0.lock().expect("statistics queue");
                        if state.active[job.slot]
                            .as_ref()
                            .is_some_and(|active| Arc::ptr_eq(active, &job.cancel))
                        {
                            state.active[job.slot] = None;
                        }
                        // Capture suspension must not strand an unchanged frozen
                        // pane forever. Retain one immutable target to recompute
                        // after resume, not partially computed sorting state.
                        if job.cancel.load(Ordering::Acquire)
                            && !state.closed
                            && state.epochs[job.slot] == job.epoch
                            && state.pending[job.slot].is_none()
                        {
                            state.pending[job.slot] = Some(Job {
                                slot: job.slot,
                                revision: job.revision,
                                result: job.result.clone(),
                                cancel: Arc::new(AtomicBool::new(false)),
                                epoch: job.epoch,
                            });
                        }
                    }
                    if let Ok(result) = &answer {
                        retired.push(result.clone());
                    }
                    let mut state = mailbox.0.lock().expect("chart mailbox");
                    let demand = &mut state.demands[job.slot];
                    let replaced = if !job.cancel.load(Ordering::Acquire)
                        && demand.revision == job.revision
                        && demand.target.as_ref().is_some_and(|target| {
                            same_presentation(&job.result.request, target)
                                && target.prefix.phase != CapturePhase::Collecting
                                && (answer.is_ok() || target.id == job.result.request.id)
                        }) {
                        let preview = if answer.is_ok()
                            && demand.preview.as_ref().is_some_and(|preview| {
                                preview.as_ref().is_ok_and(|preview| {
                                    preview.request.id <= job.result.request.id
                                })
                            }) {
                            demand.preview.take()
                        } else {
                            None
                        };
                        Some((demand.result.replace(answer), preview))
                    } else {
                        None
                    };
                    drop(state);
                    if replaced.is_some() {
                        mailbox
                            .0
                            .lock()
                            .expect("chart mailbox")
                            .report
                            .processed_targets += 1;
                        updates.notify();
                    }
                    drop(replaced);
                }
            })
            .expect("chart statistics worker");
        Self {
            queue,
            thread: Some(thread),
        }
    }

    pub fn cancel(&self, slot: usize) {
        let mut state = self.queue.0.lock().expect("statistics queue");
        state.epochs[slot] = state.epochs[slot].wrapping_add(1);
        if let Some(cancel) = &state.active[slot] {
            cancel.store(true, Ordering::Release);
        }
        if let Some(job) = &state.pending[slot] {
            job.cancel.store(true, Ordering::Release);
        }
        self.queue.1.notify_one();
    }

    /// Capture owns priority across all slots, including hidden frozen panels.
    /// Mark under the small queue lock; the worker releases cached histories.
    pub fn suspend(&self) {
        let mut state = self.queue.0.lock().expect("statistics queue");
        if state.suspended {
            return;
        }
        state.suspended = true;
        for cancel in state.active.iter().flatten() {
            cancel.store(true, Ordering::Release);
        }
        state.clear_caches = true;
        self.queue.1.notify_one();
    }

    pub fn resume(&self) {
        self.queue.0.lock().expect("statistics queue").suspended = false;
        self.queue.1.notify_one();
    }

    pub fn stop(&self) {
        let mut state = self.queue.0.lock().expect("statistics queue");
        state.closed = true;
        for cancel in state.active.iter().flatten() {
            cancel.store(true, Ordering::Release);
        }
        for job in state.pending.iter().flatten() {
            job.cancel.store(true, Ordering::Release);
        }
        self.queue.1.notify_one();
    }

    pub fn clear_cached_analysis(&self) {
        let mut state = self.queue.0.lock().expect("statistics queue");
        state.clear_caches = true;
        self.queue.1.notify_one();
    }

    /// Removing a pane drops its cache on this worker, not the UI caller.
    pub fn retire(&self, slot: usize) {
        self.cancel(slot);
        self.queue.0.lock().expect("statistics queue").clear_gaps[slot] = true;
        self.queue.1.notify_one();
    }

    pub fn submit(&self, slot: usize, revision: u64, result: Arc<ChartResult>) {
        self.cancel(slot);
        let mut state = self.queue.0.lock().expect("statistics queue");
        if state.closed {
            return;
        }
        let epoch = state.epochs[slot];
        let retired = state.pending[slot].replace(Job {
            slot,
            revision,
            result,
            cancel: Arc::new(AtomicBool::new(false)),
            epoch,
        });
        self.queue.1.notify_one();
        drop(state);
        drop(retired);
    }

    pub fn shutdown(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for StatisticsWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(super) fn complete(
    base: &ChartResult,
    cancel: &AtomicBool,
    time_cache: &mut Vec<(
        u64,
        u32,
        Arc<SessionSnapshot>,
        clicksync_chart::TimeBasis,
        Arc<link::TimeIndex>,
    )>,
    gap_cache: &mut GapCache,
) -> Result<Arc<ChartResult>, String> {
    let mut result = base.with_view(base.request.id, base.request.view);
    populate(&mut result, cancel, time_cache, gap_cache)?;
    Ok(Arc::new(result))
}

/// Synchronous and deferred callers share admission, cancellation and completion
/// semantics. Only the owner/scheduling differs, never the statistical contract.
pub(super) fn populate(
    result: &mut ChartResult,
    cancel: &AtomicBool,
    time_cache: &mut Vec<(
        u64, u32, Arc<SessionSnapshot>, clicksync_chart::TimeBasis, Arc<link::TimeIndex>,
    )>,
    gap_cache: &mut GapCache,
) -> Result<(), String> {
    let cancelled = || cancel.load(Ordering::Acquire);
    gap_cache.retain_for(&result.request);
    for dataset in &mut result.datasets {
        if cancelled() {
            return Err("statistics cancelled".into());
        }
        let request = &result.request;
        let snapshot = &request
            .prefix
            .datasets
            .iter()
            .find(|(key, _)| *key == dataset.device_key)
            .ok_or("statistics dataset missing")?
            .1;
        let parameters = request.parameters_for(dataset.device_key);
        let secondary = request.secondary_metric.map(|metric| ChartParameters {
            metric,
            ..parameters.clone()
        });
        let range = request.analysis.as_ref().and_then(|a| a.range);
        if dataset.statistics.is_none() {
            let bytes = clicksync_chart::analysis::detail::DetailStatistics::scratch_bytes(
                &parameters, dataset.exact_primary.iter().map(|block| block.samples.len()).sum(),
            ).ok_or("statistics capacity overflow")?.max(secondary.as_ref().map(|parameters|
                clicksync_chart::analysis::detail::DetailStatistics::scratch_bytes(parameters,
                    dataset.exact_secondary.iter().map(|block| block.samples.len()).sum())
            ).unwrap_or(Some(0)).ok_or("statistics capacity overflow")?);
            let scratch = result
                .byte_budget
                .as_ref()
                .map(|budget| budget.try_reserve(bytes))
                .transpose()
                .map_err(|error| error.to_string())?;
            dataset.statistics = Some(Arc::new(
                clicksync_chart::analysis::detail::DetailStatistics::compute_cancellable(
                    fixed(dataset.device_key, snapshot, request.prefix.complete),
                    &parameters,
                    &dataset.exact_primary,
                    secondary
                        .as_ref()
                        .map(|p| (p, dataset.exact_secondary.as_slice())),
                    range,
                    &cancelled,
                )
                .ok_or("statistics cancelled or allocation failed")?,
            ));
            drop(scratch);
        }
        if let Some(analysis) = &request.analysis
            && analysis.options.gaps
            && analysis
                .options
                .gap_dataset
                .is_none_or(|key| key == dataset.device_key)
            && request.kind != PlotKind::Histogram
        {
            let layer = if parameters.metric == clicksync_chart::Metric::Trajectory {
                GapLayer::TrajectorySteps
            } else {
                GapLayer::TimeBands
            };
            dataset.gaps = Some(gap_cache.index(
                request, dataset.device_key, snapshot, layer, result.byte_budget.as_ref(), &cancelled,
            )?);
        }
        if cancelled() {
            return Err("statistics cancelled".into());
        }
        dataset.histogram_statistics =
            clicksync_chart::analysis::detail::HistogramStatistics::compute(&dataset.histogram);
        let times = if request.prefix.datasets.len() > 1 {
            if let Some((_, _, _, _, times)) =
                time_cache.iter().find(|(source, key, input, basis, _)| {
                    *source == request.source_version
                        && *key == dataset.device_key
                        && Arc::ptr_eq(input, snapshot)
                        && *basis == parameters.time_basis
                })
            {
                times.clone()
            } else {
                let times = link::TimeIndex::prepare(
                    snapshot,
                    parameters.time_basis,
                    result.byte_budget.as_ref(),
                    &cancelled,
                )?;
                time_cache.push((
                    request.source_version,
                    dataset.device_key,
                    snapshot.clone(),
                    parameters.time_basis,
                    times.clone(),
                ));
                times
            }
        } else {
            Arc::default()
        };
        dataset.link_index = Some(Arc::new(link::LinkIndex::with_times(
            dataset,
            &parameters,
            times,
            &cancelled,
        )?));
    }
    if cancelled() {
        return Err("statistics cancelled".into());
    }
    result.stage = ChartStage::Complete;
    Ok(())
}
