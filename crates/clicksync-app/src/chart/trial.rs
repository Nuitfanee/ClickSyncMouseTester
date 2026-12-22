//! Bounded cooperative scheduling for the production chart worker.
use super::*;

pub const MAX_DEMANDS: usize = 4;

/// A bounded rotation. The original public submit APIs retain the four-view order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemandSchedule {
    order: [usize; 6],
    len: usize,
}

impl Default for DemandSchedule {
    fn default() -> Self {
        Self {
            order: [0, 1, 0, 2, 0, 3],
            len: 6,
        }
    }
}

impl DemandSchedule {
    pub fn new(order: &[usize]) -> Result<Self, String> {
        if order.len() > 6 || order.iter().any(|slot| *slot >= MAX_DEMANDS) {
            return Err("invalid chart rotation".into());
        }
        let mut schedule = Self {
            order: [0; 6],
            len: order.len(),
        };
        schedule.order[..order.len()].copy_from_slice(order);
        Ok(schedule)
    }

    pub fn includes(self, slot: usize) -> bool {
        self.order[..self.len].contains(&slot)
    }
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct TrialReport {
    pub steps: [u64; MAX_DEMANDS],
    pub completed: [u64; MAX_DEMANDS],
    pub merged: [u64; MAX_DEMANDS],
    pub discarded: [u64; MAX_DEMANDS],
    pub maximum_pending: usize,
    pub maximum_active: usize,
    pub max_step_us: [u64; MAX_DEMANDS],
    pub max_assembly_us: [u64; MAX_DEMANDS],
}

#[derive(Default)]
pub(super) struct Demand {
    target: Option<ChartRequest>,
    pending: Option<ChartRequest>,
    active: Option<ChartRequest>,
    cache: EngineCache,
    work: std::collections::HashMap<u32, clicksync_chart::Work>,
    base_published: bool,
    derived: Option<Arc<ChartResult>>,
    derived_pending: Option<Arc<ChartResult>>,
    derived_work: std::collections::HashMap<u32, clicksync_chart::Work>,
    derived_turn: bool,
    latest_base: Option<Arc<ChartResult>>,
    latest_trend: Option<Arc<TrendLayer>>,
    retired_shared: Option<shared_analysis::SharedAnalysis>,
    assembly: Option<assembly::Assembly>,
    trend_assembly: Option<assembly::TrendAssembly>,
}

pub struct CooperativeTrial {
    demands: [Demand; MAX_DEMANDS],
    cursor: usize,
    schedule: DemandSchedule,
    quotas: [usize; MAX_DEMANDS],
    report: TrialReport,
    byte_budget: Option<Arc<clicksync_core::SharedByteBudget>>,
    preview: Option<(usize, Arc<ChartResult>)>,
    pub(super) defer_statistics: bool,
    shared: shared_analysis::SharedAnalysis,
}

impl Default for CooperativeTrial {
    fn default() -> Self {
        Self {
            demands: std::array::from_fn(|_| Demand::default()),
            cursor: 0,
            schedule: DemandSchedule::default(),
            quotas: [ANALYSIS_BLOCK; MAX_DEMANDS],
            report: TrialReport::default(),
            byte_budget: None,
            preview: None,
            defer_statistics: false,
            shared: Default::default(),
        }
    }
}

impl CooperativeTrial {
    pub(super) fn take_preview(&mut self) -> Option<(usize, Arc<ChartResult>)> {
        self.preview.take()
    }
    pub fn with_budget(budget: Arc<clicksync_core::SharedByteBudget>) -> Self {
        Self {
            byte_budget: Some(budget),
            ..Self::default()
        }
    }
    pub fn set_schedule(&mut self, schedule: DemandSchedule) {
        if self.schedule != schedule {
            self.schedule = schedule;
            self.cursor = 0;
        }
    }

    pub(super) fn next_slot(&self) -> Option<usize> {
        (self.schedule.len > 0).then(|| self.schedule.order[self.cursor])
    }

    /// Production keeps the sole latest pending request in its shared mailbox.
    /// Move it into this turn only when the active input is done or superseded.
    pub(super) fn receive_latest(
        &mut self,
        slot: usize,
        target: &ChartRequest,
        pending: &mut Option<ChartRequest>,
    ) {
        let demand = &mut self.demands[slot];
        if demand.target.as_ref().is_none_or(|old| old.id != target.id) {
            demand.target = Some(target.clone());
        }
        if demand
            .active
            .as_ref()
            .is_none_or(|active| !same_presentation(active, target))
            && let Some(next) = pending.take()
        {
            // A derived turn may leave a transferred raw request pending locally.
            // An empty shared mailbox must not erase that final fixed prefix.
            demand.pending = Some(next);
        }
    }

    pub fn set_quota(&mut self, slot: usize, records: usize) -> Result<(), String> {
        if slot >= MAX_DEMANDS || records == 0 || records > ANALYSIS_BLOCK {
            return Err("invalid trial compute quota".into());
        }
        self.quotas[slot] = records;
        Ok(())
    }

    #[cfg(test)]
    pub fn submit(&mut self, slot: usize, request: ChartRequest) -> Result<(), String> {
        let demand = self.demands.get_mut(slot).ok_or("trial demand limit")?;
        if let Some(old) = &demand.target
            && (request.id <= old.id
                || request.source_version < old.source_version
                || (request.source_version == old.source_version
                    && (request.prefix.generation < old.prefix.generation
                        || (request.prefix.generation == old.prefix.generation
                            && request.prefix.received_sequence < old.prefix.received_sequence))))
        {
            return Err("regressed trial request".into());
        }
        if matches!(request.view, ViewMode::Follow { window_ms } if !window_ms.is_finite() || window_ms <= 0.0)
        {
            return Err("invalid trial follow window".into());
        }
        if demand.pending.is_some() {
            self.report.merged[slot] += 1;
        }
        demand.target = Some(request.clone());
        demand.pending = Some(request);
        self.report.maximum_pending = self.report.maximum_pending.max(
            self.demands
                .iter()
                .filter(|demand| demand.pending.is_some())
                .count(),
        );
        Ok(())
    }

    pub fn remove(&mut self, slot: usize) -> Result<(), String> {
        drop(self.retire(slot)?);
        Ok(())
    }

    pub(super) fn retire(&mut self, slot: usize) -> Result<Demand, String> {
        let demand = self.demands.get_mut(slot).ok_or("trial demand limit")?;
        self.report.discarded[slot] += u64::from(demand.active.is_some());
        let mut retired = std::mem::take(demand);
        retired.retired_shared = Some(std::mem::take(&mut self.shared));
        Ok(retired)
    }

    pub fn report(&self) -> TrialReport {
        self.report.clone()
    }

    pub(super) fn cached_values(&self) -> ([usize; MAX_DEMANDS], [usize; MAX_DEMANDS]) {
        (
            std::array::from_fn(|slot| {
                self.demands[slot]
                    .cache
                    .datasets
                    .iter()
                    .map(|(_, engine, _, _)| engine.cached_value_bytes())
                    .chain(
                        self.demands[slot]
                            .cache
                            .secondary
                            .iter()
                            .map(|(_, cached)| cached.engine.cached_value_bytes()),
                    )
                    .chain(
                        self.demands[slot]
                            .cache
                            .trends
                            .iter()
                            .map(|(_, c)| c.engine.cached_value_bytes()),
                    )
                    .sum()
            }),
            std::array::from_fn(|slot| {
                self.demands[slot].cache.datasets.len()
                    + self.demands[slot].cache.secondary.len()
                    + self.demands[slot].cache.trends.len()
            }),
        )
    }

    pub fn is_idle(&self) -> bool {
        self.demands.iter().enumerate().all(|(slot, demand)| {
            !self.schedule.includes(slot)
                || (demand.active.is_none()
                    && demand.pending.is_none()
                    && demand.derived.is_none()
                    && demand.derived_pending.is_none())
        })
    }

    pub(super) fn slot_idle(&self, slot: usize) -> bool {
        let demand = &self.demands[slot];
        demand.active.is_none()
            && demand.pending.is_none()
            && demand.derived.is_none()
            && demand.derived_pending.is_none()
    }

    pub fn pending_count(&self) -> usize {
        self.demands
            .iter()
            .enumerate()
            .filter(|(slot, demand)| self.schedule.includes(*slot) && demand.pending.is_some())
            .count()
    }

    /// Only discard reconstructible hidden state, never a reader's result.
    /// Called on the worker outside the mailbox lock after display eviction.
    pub(super) fn reclaim_hidden(&mut self) {
        self.shared.clear();
        for (slot, demand) in self.demands.iter_mut().enumerate() {
            if !self.schedule.includes(slot) && demand.cache.identity.is_some() {
                demand.cache = EngineCache::default();
                demand.assembly = None;
                demand.trend_assembly = None;
                demand.active = None;
                demand.pending = demand.target.clone();
                demand.work.clear();
                demand.base_published = false;
                demand.derived = None;
                demand.derived_pending = None;
                demand.derived_work.clear();
                demand.latest_base = None;
                demand.latest_trend = None;
            }
        }
    }

    /// Trajectory gets alternate turns; every monitor gets a turn in six steps.
    /// A newer compatible prefix coalesces pending work without cancelling active work.
    #[cfg(test)]
    pub fn step(&mut self) -> Result<Option<(usize, Arc<ChartResult>)>, String> {
        match self.step_completion(&AtomicBool::new(false)) {
            Some((slot, _, answer)) => answer.map(|result| Some((slot, result))),
            None => Ok(None),
        }
    }

    pub(super) fn step_completion(
        &mut self,
        cancelled: &AtomicBool,
    ) -> Option<(usize, ChartRequest, ChartAnswer)> {
        let slot = self.next_slot()?;
        let started = Instant::now();
        self.cursor = (self.cursor + 1) % self.schedule.len;
        let answer = self.advance_slot(slot, cancelled);
        self.report.max_step_us[slot] =
            self.report.max_step_us[slot].max(started.elapsed().as_micros() as u64);
        match answer {
            Ok(Some((_, result))) => Some((slot, result.request.clone(), Ok(result))),
            Ok(None) => None,
            Err(error) => {
                let demand = &mut self.demands[slot];
                let request = demand.target.clone()?;
                demand.active = None;
                demand.pending = None;
                demand.assembly = None;
                demand.trend_assembly = None;
                demand.derived = None;
                demand.derived_pending = None;
                demand.derived_work.clear();
                demand.latest_base = None;
                demand.latest_trend = None;
                demand.cache = EngineCache::default();
                Some((slot, request, Err(error)))
            }
        }
    }

    fn advance_slot(
        &mut self,
        slot: usize,
        cancelled: &AtomicBool,
    ) -> Result<Option<(usize, Arc<ChartResult>)>, String> {
        let demand = &mut self.demands[slot];
        if demand
            .derived
            .as_ref()
            .or(demand.derived_pending.as_ref())
            .or(demand.latest_base.as_ref())
            .is_some_and(|derived| {
                demand
                    .target
                    .as_ref()
                    .is_none_or(|target| !same_presentation(&derived.request, target))
            })
        {
            demand.derived = None;
            demand.trend_assembly = None;
            demand.derived_pending = None;
            demand.derived_work.clear();
            demand.latest_base = None;
            demand.latest_trend = None;
            demand.cache.trends.clear();
            demand.cache.trend_leases.clear();
        }
        // One owner, two bounded lanes: a slow exact trend never gates admitting
        // a newer raw prefix, and new input never cancels the active trend prefix.
        let raw_ready = demand.active.is_some() || demand.pending.is_some();
        let derived_ready = demand.derived.is_some() || demand.derived_pending.is_some();
        let derive = derived_ready && (!raw_ready || demand.derived_turn);
        demand.derived_turn = !derive;
        if derive {
            return self.advance_derived(slot, cancelled);
        }
        let demand = &mut self.demands[slot];
        if demand.active.as_ref().is_some_and(|active| {
            demand
                .target
                .as_ref()
                .is_none_or(|target| !same_presentation(active, target))
        }) {
            demand.active = None;
            demand.assembly = None;
            demand.cache = EngineCache::default();
            self.report.discarded[slot] += 1;
        }
        if demand.active.is_none() {
            demand.active = demand.pending.take();
            demand.work.clear();
            demand.base_published = false;
        }
        let Some(request) = demand.active.as_ref() else {
            return Ok(None);
        };
        self.report.maximum_active = 1;
        self.report.steps[slot] += 1;
        let identity = (
            request.source_version,
            request.prefix.generation,
            request.prefix.datasets.iter().map(|(key, snapshot)| (*key, snapshot.generation())).collect(),
            request.parameters.clone(),
            request.dataset_cpi.clone(),
            request.secondary_metric,
            request.kind,
        );
        if demand.cache.identity.as_ref() != Some(&identity) {
            demand.assembly = None;
            demand.cache = EngineCache {
                identity: Some(identity),
                ..Default::default()
            };
        }
        let mut remaining = self.quotas[slot];
        let started = Instant::now();
        for (key, snapshot) in &request.prefix.datasets {
            if !demand.cache.datasets.iter().any(|(id, _, _, _)| id == key) {
                let parameters = request.parameters_for(*key);
                let engine = self
                    .shared
                    .find(request, *key, snapshot, &parameters)
                    .map(Ok)
                    .unwrap_or_else(|| ChartEngine::new(parameters, GEOMETRY_BLOCK))
                    .map_err(|error| error.to_string())?;
                demand.cache.datasets.push((*key, engine, None, None));
            }
            let (_, engine, _, _) = demand
                .cache
                .datasets
                .iter_mut()
                .find(|(id, _, _, _)| id == key)
                .expect("trial engine");
            let prefix = fixed(*key, snapshot, request.prefix.complete);
            if let Some(budget) = &self.byte_budget {
                engine.set_budget(budget.clone());
            }
            remaining = advance_part(
                engine,
                prefix,
                remaining,
                demand.work.entry(*key).or_default(),
                started,
                cancelled,
            )?;
            if let Some(metric) = request.secondary_metric {
                if !demand.cache.secondary.iter().any(|(id, _)| id == key) {
                    let mut parameters = request.parameters_for(*key);
                    parameters.metric = metric;
                    let engine = self
                        .shared
                        .find(request, *key, snapshot, &parameters)
                        .map(Ok)
                        .unwrap_or_else(|| ChartEngine::new(parameters, GEOMETRY_BLOCK))
                        .map_err(|error| error.to_string())?;
                    demand.cache.secondary.push((
                        *key,
                        SecondaryCache {
                            engine,
                            scene: None,
                            tagged: Vec::new(),
                        },
                    ));
                }
                let (_, secondary) = demand
                    .cache
                    .secondary
                    .iter_mut()
                    .find(|(id, _)| id == key)
                    .expect("trial secondary engine");
                if let Some(budget) = &self.byte_budget {
                    secondary.engine.set_budget(budget.clone());
                }
                remaining = advance_part(
                    &mut secondary.engine,
                    prefix,
                    remaining,
                    demand.work.entry(*key).or_default(),
                    started,
                    cancelled,
                )?;
            }
        }
        let base_complete = request.prefix.datasets.iter().all(|(key, snapshot)| {
            demand.cache.datasets.iter().any(|(id, engine, _, _)| {
                id == key && engine.state().processed_end == snapshot.event_count()
            }) && (request.secondary_metric.is_none()
                || demand.cache.secondary.iter().any(|(id, cached)| {
                    id == key && cached.engine.state().processed_end == snapshot.event_count()
                }))
        });
        let needs_preview = request.trend_metrics().next().is_some()
            || (request.analysis.is_some() && request.prefix.phase != CapturePhase::Collecting);
        // Keep the daily path economical. Large cold inputs prepare exact
        // geometry/index blocks cooperatively before final result assembly.
        // No simplification, partial-completion semantics or viewport changes.
        if base_complete && request.kind != PlotKind::Histogram && request.secondary_metric.is_none()
            && request.prefix.datasets.iter().any(|(_, s)| s.event_count() > 100_000)
        {
            if demand.assembly.as_ref().is_some_and(|a| !a.matches(request)) {
                demand.assembly = None;
            }
            if demand.assembly.is_none() {
                // Finalization can revise a window tail. Prepare only its final
                // exact version; analyze's subsequent metadata call is a no-op.
                for (key, snapshot) in &request.prefix.datasets {
                    let (_, engine, _, _) = demand.cache.datasets.iter_mut()
                        .find(|(id, _, _, _)| id == key).unwrap();
                    let prefix = fixed(*key, snapshot, request.prefix.complete);
                    let work = settle_prefix(engine, prefix, request.prefix.phase,
                        snapshot.status())?;
                    add_work(demand.work.entry(*key).or_default(), &work);
                }
                if !assembly::Assembly::ready(&demand.cache) {
                    let leases = self.byte_budget.as_ref()
                        .map(|budget| reserve_scene(&mut demand.cache, request, budget))
                        .transpose()?.unwrap_or_default();
                    demand.assembly = Some(assembly::Assembly::new(request, &demand.cache, leases)?);
                }
            }
            if let Some(assembly) = &mut demand.assembly {
                if !assembly.step(&demand.cache, cancelled)? { return Ok(None); }
                demand.assembly.take().unwrap().finish(&mut demand.cache)?;
            }
        }
        let stage = if base_complete && !demand.base_published && needs_preview {
            demand.base_published = true;
            ChartStage::Base
        } else if base_complete {
            if self.defer_statistics
                && request.analysis.is_some()
                && request.prefix.phase != CapturePhase::Collecting
            {
                ChartStage::Geometry
            } else {
                ChartStage::Complete
            }
        } else {
            return Ok(None);
        };
        let request = if stage != ChartStage::Base {
            demand.active.take().expect("completed trial")
        } else {
            request.clone()
        };
        let started = Instant::now();
        // Each published result owns distinct geometry/link directories, even
        // when its immutable scene payload is shared with an older reader.
        let scene_leases = self.byte_budget.as_ref()
            .map(|budget| reserve_scene(&mut demand.cache, &request, budget))
            .transpose()?.unwrap_or_default();
        let histogram_scratch = if request.kind == PlotKind::Histogram {
            let bytes = request
                .prefix
                .datasets
                .iter()
                .try_fold(0usize, |total, (_, snapshot)| {
                    snapshot
                        .event_count()
                        .checked_mul(24)
                        .and_then(|n| total.checked_add(n))
                })
                .ok_or("histogram capacity overflow")?;
            self.byte_budget
                .as_ref()
                .map(|budget| budget.try_reserve(bytes))
                .transpose()
                .map_err(|error| error.to_string())?
        } else {
            None
        };
        let mut result = demand.cache.analyze(
            request,
            cancelled,
            self.byte_budget.as_ref(),
            stage,
        )?;
        drop(histogram_scratch);
        result.byte_budget = self.byte_budget.clone();
        // Results share immutable scene payloads, not the engine's mutable
        // working arrays. Keeping those leases here outlives the arrays after
        // cancellation/failure and can prevent an otherwise valid retry.
        result.managed = scene_leases;
        demand.cache.scene_leases = result.managed.clone();
        if self.byte_budget.as_ref().is_none_or(|budget| {
            budget.reserved_bytes() < CACHE_SOFT_LIMIT
                && budget.available_bytes() > CAPTURE_HEADROOM
        }) {
            self.shared.remember(&result.request, &demand.cache);
        }
        if result.request.prefix.phase != CapturePhase::Collecting && stage != ChartStage::Base {
            for (_, engine, _, _) in &mut demand.cache.datasets {
                engine.release_working_scratch();
            }
            for (_, cached) in &mut demand.cache.secondary {
                cached.engine.release_working_scratch();
            }
            for (_, cached) in &mut demand.cache.trends {
                cached.engine.release_working_scratch();
            }
        }
        self.report.max_assembly_us[slot] =
            self.report.max_assembly_us[slot].max(started.elapsed().as_micros() as u64);
        for dataset in &mut result.datasets {
            if let Some(work) = demand.work.get(&dataset.device_key) {
                add_work(&mut dataset.work, work);
            }
        }
        let result = Arc::new(result);
        if stage == ChartStage::Base {
            if result.request.trend_metrics().next().is_some() {
                demand.active = None;
                demand.latest_base = Some(result.clone());
                if demand.derived.is_none() && demand.derived_pending.is_none() {
                    demand.derived = Some(result.clone());
                } else {
                    demand.derived_pending = Some(result.clone());
                }
            }
            let result = if let Some(trend) = &demand.latest_trend {
                let mut layered = result.with_view(result.request.id, result.request.view);
                layered.attach_trend(trend.clone());
                Arc::new(layered)
            } else {
                result
            };
            self.preview = Some((slot, result));
            return Ok(None);
        }
        self.report.completed[slot] += 1;
        Ok(Some((slot, result)))
    }

    fn advance_derived(
        &mut self,
        slot: usize,
        cancelled: &AtomicBool,
    ) -> Result<Option<(usize, Arc<ChartResult>)>, String> {
        let demand = &mut self.demands[slot];
        if demand.derived.is_none() {
            demand.derived = demand.derived_pending.take();
            demand.derived_work.clear();
        }
        let Some(base) = &demand.derived else {
            return Ok(None);
        };
        let request = &base.request;
        self.report.steps[slot] += 1;
        let started = Instant::now();
        let mut remaining = self.quotas[slot];
        for (key, snapshot) in &request.prefix.datasets {
            for metric in request.trend_metrics() {
                let identity = (*key, metric);
                if !demand.cache.trends.iter().any(|(id, _)| *id == identity) {
                    let mut parameters = request.parameters_for(*key);
                    parameters.metric = metric;
                    parameters.histogram = None;
                    demand
                        .cache
                        .trends
                        .push((identity, SecondaryCache::new(parameters)?));
                }
                let (_, cached) = demand
                    .cache
                    .trends
                    .iter_mut()
                    .find(|(id, _)| *id == identity)
                    .unwrap();
                if let Some(budget) = &self.byte_budget {
                    cached.engine.set_budget(budget.clone());
                }
                remaining = advance_part(
                    &mut cached.engine,
                    fixed(*key, snapshot, request.prefix.complete),
                    remaining,
                    demand.derived_work.entry(*key).or_default(),
                    started,
                    cancelled,
                )?;
            }
        }
        if !request.prefix.datasets.iter().all(|(key, snapshot)| {
            request.trend_metrics().all(|metric| {
                demand.cache.trends.iter().any(|((id, kind), cached)| {
                    id == key
                        && *kind == metric
                        && cached.engine.state().processed_end == snapshot.event_count()
                })
            })
        }) {
            return Ok(None);
        }
        let valid = || !cancelled.load(Ordering::Acquire);
        let started = Instant::now();
        let sliced = request.analysis.as_ref().is_some_and(|a| a.range.is_none())
            && request.prefix.datasets.iter().any(|(_, s)| s.event_count() > 100_000);
        let leases = if sliced {
            if demand.trend_assembly.is_none() {
                for (key, snapshot) in &request.prefix.datasets {
                    for metric in request.trend_metrics() {
                        let (_, cached) = demand.cache.trends.iter_mut()
                            .find(|(id, _)| *id == (*key, metric)).unwrap();
                        let work = settle_prefix(&mut cached.engine, fixed(*key, snapshot, request.prefix.complete),
                            request.prefix.phase, snapshot.status())?;
                        add_work(demand.derived_work.entry(*key).or_default(), &work);
                    }
                }
                let leases = self.byte_budget.as_ref()
                    .map(|budget| reserve_scene(&mut demand.cache, request, budget))
                    .transpose()?.unwrap_or_default();
                demand.trend_assembly = Some(assembly::TrendAssembly::new(base, &demand.cache, leases)?);
            }
            if !demand.trend_assembly.as_mut().unwrap().step(&demand.cache, cancelled)? {
                return Ok(None);
            }
            demand.trend_assembly.take().unwrap().finish(&mut demand.cache)?
        } else {
            self.byte_budget.as_ref()
                .map(|budget| reserve_scene(&mut demand.cache, request, budget))
                .transpose()?.unwrap_or_default()
        };
        demand.cache.trend_leases = leases.clone();
        let mut result = base.with_view(request.id, request.view);
        demand
            .cache
            .append_trends(&result.request, &mut result.datasets, &valid)?;
        for dataset in &mut result.datasets {
            if let Some(work) = demand.derived_work.get(&dataset.device_key) {
                add_work(&mut dataset.work, work);
            }
        }
        let trend = Arc::new(TrendLayer {
            request: request.clone(),
            blocks: result
                .datasets
                .iter()
                .map(|dataset| {
                    (
                        dataset.device_key,
                        dataset
                            .scene
                            .blocks
                            .iter()
                            .filter(|block| block.key.kind & (1 << 17) != 0)
                            .cloned()
                            .collect(),
                    )
                })
                .collect(),
            _managed: leases,
        });
        result.trend = Some(trend.clone());
        demand.latest_trend = Some(trend.clone());
        for dataset in &mut result.datasets {
            (
                dataset.plot_origin,
                dataset.plot_bounds,
                dataset.bounds_work,
            ) = demand
                .cache
                .bounds
                .entry(dataset.device_key)
                .or_default()
                .measure(&dataset.scene, &valid)?;
        }
        let frozen = request.analysis.is_some() && request.prefix.phase != CapturePhase::Collecting;
        result.stage = if frozen {
            ChartStage::Geometry
        } else {
            ChartStage::Complete
        };
        let result = Arc::new(result);
        let result = if frozen && !self.defer_statistics {
            statistics_worker::complete(&result, cancelled, &mut Vec::new(), &mut demand.cache.gaps)?
        } else {
            result
        };
        if let Some(latest) = &demand.latest_base
            && latest.request.id > request.id
        {
            let mut layered = latest.with_view(latest.request.id, latest.request.view);
            layered.attach_trend(trend);
            self.preview = Some((slot, Arc::new(layered)));
        }
        if frozen {
            for (_, cached) in &mut demand.cache.trends {
                cached.engine.release_working_scratch();
            }
        }
        demand.derived = None;
        demand.derived_work.clear();
        self.report.max_assembly_us[slot] =
            self.report.max_assembly_us[slot].max(started.elapsed().as_micros() as u64);
        self.report.completed[slot] += 1;
        Ok(Some((slot, result)))
    }
}

fn reserve_scene(
    cache: &mut EngineCache,
    _request: &ChartRequest,
    budget: &Arc<clicksync_core::SharedByteBudget>,
) -> Result<Vec<Arc<clicksync_core::BudgetReservation>>, String> {
    // Geometry, hit-tree and instance arrays own independent allocation leases.
    // Reserve only per-result directories; statistics own their scratch leases.
    let blocks = cache
        .datasets
        .iter()
        .map(|(_, e, _, _)| e.geometry().blocks().len())
        .chain(
            cache
                .secondary
                .iter()
                .map(|(_, e)| e.engine.geometry().blocks().len()),
        )
        .chain(
            cache
                .trends
                .iter()
                .map(|(_, e)| e.engine.geometry().blocks().len()),
        )
        .sum::<usize>();
    let bytes = blocks
        .checked_mul(512)
        .and_then(|n| n.checked_add(4096))
        .ok_or("scene directory capacity overflow")?;
    Ok(vec![Arc::new(
        budget
            .try_reserve(bytes)
            .map_err(|error| error.to_string())?,
    )])
}

fn advance_part(
    engine: &mut ChartEngine,
    prefix: FixedPrefix<'_>,
    remaining: usize,
    work: &mut clicksync_chart::Work,
    started: Instant,
    cancelled: &AtomicBool,
) -> Result<usize, String> {
    let mut remaining = remaining;
    if cancelled.load(Ordering::Acquire) {
        return Err("chart worker cancelled".into());
    }
    while remaining > 0 && engine.state().processed_end < prefix.len() {
        let start = engine.state().processed_end;
        let end = (start + remaining.min(1024)).min(prefix.len());
        let delta = engine
            .advance(prefix.with_end(end).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
        add_work(work, &delta.work);
        remaining -= end - start;
        // Always finish useful work before yielding. Setup or a descheduled
        // thread can consume the target slice before the first block begins.
        if cancelled.load(Ordering::Acquire) {
            return Err("chart worker cancelled".into());
        }
        if started.elapsed() >= Duration::from_millis(2) {
            return Ok(0);
        }
    }
    Ok(remaining)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use clicksync_chart::{Axis, Metric};
    use clicksync_core::{RawMouseMovementMode, RawMouseRecord, Session};

    #[test]
    fn transferred_pending_is_replaced_by_latest_identity_and_cleared_on_retirement() {
        let mut trial = CooperativeTrial::default();
        let first = request(0, prefix(8), 1);
        let mut mailbox = Some(first.clone());
        trial.receive_latest(0, &first, &mut mailbox);
        assert!(mailbox.is_none());
        trial.receive_latest(0, &first, &mut mailbox);
        assert_eq!(trial.demands[0].pending.as_ref().unwrap().id, 1);
        let mut replacement = request(0, prefix(16), 2);
        replacement.source_version = 2;
        mailbox = Some(replacement.clone());
        trial.receive_latest(0, &replacement, &mut mailbox);
        assert!(mailbox.is_none());
        assert_eq!(trial.demands[0].target.as_ref().unwrap().id, 2);
        assert_eq!(trial.demands[0].pending.as_ref().unwrap().source_version, 2);
        trial.remove(0).unwrap();
        assert!(trial.slot_idle(0));
        assert!(trial.demands[0].target.is_none());
    }

    #[test]
    fn transferred_frozen_prefix_survives_a_derived_turn_and_empty_mailbox() {
        let mut trial = CooperativeTrial {
            defer_statistics: true,
            ..Default::default()
        };
        trial.set_schedule(DemandSchedule::new(&[3]).unwrap());
        let mut session = Session::default_with_metadata(Default::default()).unwrap();
        session.begin_collecting(100, true, false).unwrap();
        for i in 0..64 {
            session
                .append(RawMouseRecord::new(
                    1,
                    -1,
                    100 + i * 1250,
                    i + 1,
                    i + 1,
                    RawMouseMovementMode::Relative,
                ))
                .unwrap();
        }
        session.set_capture_evidence(clicksync_core::session::CaptureEvidence {
            generation: Some(1),
            received_sequence: Some(64),
            ..session.capture_evidence()
        });
        let live_prefix = Arc::new(SessionPrefix {
            datasets: vec![(1, Arc::new(session.snapshot().unwrap()))],
            ..(*prefix(64)).clone()
        });
        let mut live = request(3, live_prefix, 1);
        live.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: None,
            options: crate::product::performance_analysis::PlotOptions {
                trend: true,
                ..Default::default()
            },
        });
        let mut pending = Some(live.clone());
        trial.receive_latest(3, &live, &mut pending);
        for _ in 0..100 {
            let _ = trial.step_completion(&AtomicBool::new(false));
            if trial.take_preview().is_some() {
                break;
            }
        }
        assert!(trial.demands[3].derived.is_some());
        let mut frozen = live.clone();
        frozen.id = 2;
        session.pause();
        frozen.prefix = Arc::new(SessionPrefix {
            phase: CapturePhase::Paused,
            datasets: vec![(1, Arc::new(session.snapshot().unwrap()))],
            ..(*live.prefix).clone()
        });
        pending = Some(frozen.clone());
        trial.receive_latest(3, &frozen, &mut pending);
        assert!(pending.is_none());
        trial.demands[3].derived_turn = true;
        let _ = trial.step_completion(&AtomicBool::new(false));
        assert_eq!(trial.demands[3].pending.as_ref().unwrap().id, 2);
        trial.receive_latest(3, &frozen, &mut pending);
        assert_eq!(trial.demands[3].pending.as_ref().map(|r| r.id), Some(2));
        let mut complete = None;
        for _ in 0..100 {
            trial.receive_latest(3, &frozen, &mut pending);
            if let Some((_, request, result)) = trial.step_completion(&AtomicBool::new(false))
                && request.id == frozen.id
            {
                complete = Some(result.unwrap());
                break;
            }
        }
        let complete = complete.expect("last frozen input must finish without another submission");
        assert_eq!(complete.request.prefix.phase, CapturePhase::Paused);
        assert_eq!(complete.stage, ChartStage::Geometry);
    }

    #[test]
    fn expired_slice_advances_one_block_before_yielding_and_keeps_progress() {
        let input = prefix(4096);
        let (key, snapshot) = &input.datasets[0];
        let prefix = fixed(*key, snapshot, input.complete);
        let mut engine = ChartEngine::new(ChartParameters::new(Metric::Count(Axis::X)), 1024).unwrap();
        let mut work = clicksync_chart::Work::default();
        let expired = Instant::now() - Duration::from_secs(1);
        for end in [1024, 2048, 3072, 4096] {
            assert_eq!(advance_part(&mut engine, prefix, 8192, &mut work,
                expired, &AtomicBool::new(false)).unwrap(), 0);
            assert_eq!(engine.state().processed_end, end);
        }
        assert_eq!(work.new_record_reads, 4096);
    }

    #[test]
    fn cancelled_or_zero_quota_part_does_not_start_computation() {
        let input = prefix(4096);
        let (key, snapshot) = &input.datasets[0];
        let prefix = fixed(*key, snapshot, input.complete);
        let mut engine = ChartEngine::new(ChartParameters::new(Metric::Count(Axis::X)), 1024).unwrap();
        let mut work = clicksync_chart::Work::default();
        assert!(advance_part(&mut engine, prefix, 8192, &mut work,
            Instant::now(), &AtomicBool::new(true)).is_err());
        assert_eq!(advance_part(&mut engine, prefix, 0, &mut work,
            Instant::now(), &AtomicBool::new(false)).unwrap(), 0);
        assert_eq!(engine.state().processed_end, 0);
        assert_eq!(work.new_record_reads, 0);
    }

    #[test]
    fn assembly_coalesces_new_input_without_starving_a_fixed_prefix() {
        let mut trial = CooperativeTrial::default();
        trial.set_schedule(DemandSchedule::new(&[0]).unwrap());
        trial.submit(0, request(0, prefix(100_001), 1)).unwrap();
        for _ in 0..10_000 {
            assert!(trial.step().unwrap().is_none());
            if trial.demands[0].assembly.is_some() { break; }
        }
        assert!(trial.demands[0].assembly.is_some());
        trial.submit(0, request(0, prefix(100_129), 2)).unwrap();
        let first = (0..10_000).find_map(|_| trial.step().unwrap().map(|(_, r)| r)).unwrap();
        assert_eq!(first.request.id, 1);
        assert_eq!(first.datasets[0].scene.state.processed_end, 100_001);
        assert!(trial.demands[0].assembly.is_none());
        let second = (0..10_000).find_map(|_| trial.step().unwrap().map(|(_, r)| r)).unwrap();
        assert_eq!(second.request.id, 2);
        assert_eq!(second.datasets[0].scene.state.processed_end, 100_129);
        assert!(Arc::ptr_eq(&first.datasets[0].scene.blocks[0], &second.datasets[0].scene.blocks[0]));
        assert_eq!(first.datasets[0].scene.state.processed_end, 100_001);
    }

    #[test]
    fn assembly_failure_clears_task_and_same_source_retry_recovers() {
        let budget = clicksync_core::SharedByteBudget::new(256 * 1024 * 1024);
        let mut trial = CooperativeTrial::with_budget(budget.clone());
        trial.set_schedule(DemandSchedule::new(&[0]).unwrap());
        let input = prefix(100_001);
        trial.submit(0, request(0, input.clone(), 1)).unwrap();
        for _ in 0..10_000 {
            assert!(trial.step().unwrap().is_none());
            if trial.demands[0].assembly.is_some() { break; }
        }
        assert!(trial.demands[0].assembly.is_some());
        let (_, _, error) = trial.step_completion(&AtomicBool::new(true)).unwrap();
        assert!(error.is_err());
        assert!(trial.demands[0].assembly.is_none());
        assert!(trial.is_idle());
        assert_eq!(budget.reserved_bytes(), 0);
        trial.submit(0, request(0, input, 2)).unwrap();
        let restored = (0..10_000).find_map(|_| trial.step().unwrap().map(|(_, r)| r)).unwrap();
        assert_eq!(restored.request.id, 2);
        assert_eq!(restored.datasets[0].scene.state.processed_end, 100_001);
    }

    #[test]
    fn assembly_replacement_does_not_publish_previous_source() {
        let mut trial = CooperativeTrial::default();
        trial.set_schedule(DemandSchedule::new(&[0]).unwrap());
        trial.submit(0, request(0, prefix(100_001), 1)).unwrap();
        for _ in 0..10_000 {
            assert!(trial.step().unwrap().is_none());
            if trial.demands[0].assembly.is_some() { break; }
        }
        assert!(trial.demands[0].assembly.is_some());
        let mut replacement = request(0, prefix(1024), 2);
        replacement.source_version = 2;
        trial.submit(0, replacement).unwrap();
        let result = (0..10_000).find_map(|_| trial.step().unwrap().map(|(_, r)| r)).unwrap();
        assert_eq!(result.request.source_version, 2);
        assert_eq!(result.datasets[0].scene.state.processed_end, 1024);
        assert!(trial.demands[0].assembly.is_none());
    }

    #[test]
    fn assembly_styled_scene_matches_complete_path_and_metadata_reuses_hit_index() {
        let input = prefix(100_001);
        let mut request = request(2, input, 1);
        request.kind = PlotKind::Points;
        request.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: None,
            options: crate::product::performance_analysis::PlotOptions {
                lines: true, stems: true, trend: false, ..Default::default()
            },
        });
        let mut reference_cache = EngineCache::default();
        let reference = reference_cache.analyze(request.clone(), &AtomicBool::new(false),
            None, ChartStage::Complete).unwrap();
        let mut trial = CooperativeTrial::default();
        trial.set_schedule(DemandSchedule::new(&[2]).unwrap());
        trial.submit(2, request.clone()).unwrap();
        let actual = (0..10_000).find_map(|_| trial.step().unwrap().map(|(_, r)| r)).unwrap();
        for (a, b) in actual.datasets[0].scene.blocks.iter().zip(&reference.datasets[0].scene.blocks) {
            assert_eq!(a.key, b.key);
            assert_eq!(&*a.instances, &*b.instances);
        }
        assert_eq!(actual.datasets[0].scene.blocks.len(), reference.datasets[0].scene.blocks.len());
        assert_eq!(actual.datasets[0].plot_bounds.map(f64::to_bits), reference.datasets[0].plot_bounds.map(f64::to_bits));
        assert_eq!(actual.datasets[0].bounds_work.scanned_instances, 0);
        request.id = 2;
        trial.submit(2, request).unwrap();
        let repeated = (0..10_000).find_map(|_| trial.step().unwrap().map(|(_, r)| r)).unwrap();
        assert!(Arc::ptr_eq(&actual.datasets[0].hit_index, &repeated.datasets[0].hit_index));
        assert_eq!(repeated.datasets[0].work.new_record_reads, 0);
    }

    #[test]
    fn trend_assembly_yields_and_matches_full_exact_scene() {
        let mut request = request(2, prefix(100_001), 1);
        request.kind = PlotKind::Points;
        request.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: None,
            options: crate::product::performance_analysis::PlotOptions {
                trend: true, ..Default::default()
            },
        });
        let mut trial = CooperativeTrial::default();
        trial.set_schedule(DemandSchedule::new(&[2]).unwrap());
        trial.submit(2, request).unwrap();
        let mut saw_assembly = false;
        let result = (0..10_000).find_map(|_| {
            let answer = trial.step().unwrap();
            saw_assembly |= trial.demands[2].trend_assembly.is_some();
            answer.map(|(_, r)| r)
        }).unwrap();
        assert!(saw_assembly);
        assert!(trial.demands[2].trend_assembly.is_none());
        assert_eq!(result.stage, ChartStage::Complete);
        let actual = &result.datasets[0];
        let trend: Vec<_> = actual.scene.blocks.iter().filter(|b| b.key.kind & (1 << 17) != 0).collect();
        let engine = &trial.demands[2].cache.trends[0].1.engine;
        let reference = PreparedScene::from_engine(engine, PlotKind::Lines).unwrap();
        assert_eq!(trend.len(), reference.blocks.len());
        for (a,b) in trend.iter().zip(&reference.blocks) {
            assert_eq!(a.origin, b.origin);
            assert_eq!(&*a.instances, &*b.instances);
        }
        assert_eq!(actual.plot_bounds.map(f64::to_bits), scene_bounds(&actual.scene).1.map(f64::to_bits));
        assert_eq!(actual.bounds_work.scanned_instances, 0);
    }

    #[test]
    fn trend_assembly_cancel_releases_and_raw_input_does_not_starve_it() {
        let budget = clicksync_core::SharedByteBudget::new(256 * 1024 * 1024);
        let mut trial = CooperativeTrial::with_budget(budget);
        trial.set_schedule(DemandSchedule::new(&[2]).unwrap());
        let mut first = request(2, prefix(100_001), 1);
        first.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: None, options: crate::product::performance_analysis::PlotOptions {
                trend: true, ..Default::default()
            },
        });
        trial.submit(2, first.clone()).unwrap();
        for _ in 0..10_000 {
            assert!(trial.step().unwrap().is_none());
            if trial.demands[2].trend_assembly.is_some() { break; }
        }
        assert!(trial.demands[2].trend_assembly.is_some());
        let mut second = first.clone();
        second.id = 2;
        second.prefix = prefix(100_129);
        trial.submit(2, second).unwrap();
        let result = (0..10_000).find_map(|_| trial.step().unwrap().map(|(_,r)|r)).unwrap();
        assert_eq!(result.request.id, 1);
        for _ in 0..10_000 {
            let _ = trial.step().unwrap();
            if trial.demands[2].trend_assembly.is_some() { break; }
        }
        assert!(trial.demands[2].trend_assembly.is_some());
        let (_, _, error) = trial.step_completion(&AtomicBool::new(true)).unwrap();
        assert!(error.is_err());
        assert!(trial.demands[2].trend_assembly.is_none());
        assert!(trial.is_idle());
        // The prior completed reader remains exact after all mutable work retires.
        assert_eq!(result.datasets[0].scene.state.processed_end, 100_001);
    }

    #[test]
    fn assembly_frozen_base_and_geometry_reuse_bounds_without_a_trend() {
        let mut trial = CooperativeTrial::default();
        trial.defer_statistics = true;
        trial.set_schedule(DemandSchedule::new(&[0]).unwrap());
        let mut request = request(0, prefix(100_001), 1);
        request.prefix = Arc::new(SessionPrefix { phase: CapturePhase::Paused,
            ..(*request.prefix).clone() });
        request.kind = PlotKind::Trajectory;
        request.analysis = Some(Default::default());
        trial.submit(0, request).unwrap();
        let mut base = None;
        let result = (0..10_000).find_map(|_| {
            let completed = trial.step().unwrap();
            if let Some((_, preview)) = trial.take_preview() { base = Some(preview); }
            completed.map(|(_,r)| r)
        }).unwrap();
        let base = base.unwrap();
        assert_eq!(base.stage, ChartStage::Base);
        assert_eq!(result.stage, ChartStage::Geometry);
        assert!(Arc::ptr_eq(&base.datasets[0].scene, &result.datasets[0].scene));
        assert!(Arc::ptr_eq(&base.datasets[0].hit_index, &result.datasets[0].hit_index));
        assert_eq!(base.datasets[0].bounds_work.scanned_instances, 0);
        assert_eq!(result.datasets[0].bounds_work.scanned_instances, 0);
        assert_eq!(result.datasets[0].plot_bounds.map(f64::to_bits),
            scene_bounds(&result.datasets[0].scene).1.map(f64::to_bits));
    }

    #[test]
    fn preview_precedes_full_result_without_changing_completion_semantics() {
        let mut trial = CooperativeTrial::default();
        let mut request = request(3, prefix(10_000), 1);
        request.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: None,
            options: crate::product::performance_analysis::PlotOptions {
                trend: true,
                ..Default::default()
            },
        });
        trial.submit(3, request).unwrap();
        let mut saw_preview = false;
        let result = loop {
            let completed = trial.step().unwrap();
            if let Some((slot, preview)) = trial.take_preview() {
                assert_eq!(slot, 3);
                assert_eq!(preview.stage, ChartStage::Base);
                assert_eq!(preview.datasets[0].scene.state.processed_end, 10_000);
                assert!(preview.datasets[0].statistics.is_none());
                let link = preview.linked_preview(1, 500, &[preview.clone()]).unwrap();
                assert_eq!(link.index, 500);
                assert_eq!(
                    link.markers[0].2[0],
                    preview.datasets[0].geometry[0].samples[500].point
                );
                saw_preview = true;
            }
            if let Some((_, result)) = completed {
                break result;
            }
        };
        assert!(saw_preview);
        assert_eq!(result.stage, ChartStage::Complete);
    }

    #[test]
    fn retained_result_does_not_retain_engine_working_reservations() {
        let budget = clicksync_core::SharedByteBudget::new(128 * 1024 * 1024);
        let mut trial = CooperativeTrial::with_budget(budget.clone());
        trial.submit(3, request(3, prefix(10_000), 1)).unwrap();
        let result = loop {
            if let Some((_, result)) = trial.step().unwrap() {
                break result;
            }
        };
        let before = budget.reserved_bytes();
        let cache = &trial.demands[3].cache;
        let working: usize = cache
            .datasets
            .iter()
            .map(|(_, engine, _, _)| engine.reserved_working_bytes())
            .chain(
                cache
                    .secondary
                    .iter()
                    .map(|(_, cached)| cached.engine.reserved_working_bytes()),
            )
            .chain(
                cache
                    .trends
                    .iter()
                    .map(|(_, cached)| cached.engine.reserved_working_bytes()),
            )
            .sum();
        trial.remove(3).unwrap();
        assert!(working > 0);
        assert!(budget.reserved_bytes() <= before - working);
        assert!(budget.reserved_bytes() > 0);
        drop(result);
        assert_eq!(budget.reserved_bytes(), 0);
    }

    #[test]
    fn same_metric_engines_own_distinct_working_reservations() {
        let budget = clicksync_core::SharedByteBudget::new(128 * 1024 * 1024);
        let mut trial = CooperativeTrial::with_budget(budget.clone());
        let mut request = request(3, prefix(1024), 1);
        request.secondary_metric = Some(request.parameters.metric);
        trial.submit(3, request).unwrap();
        let result = loop {
            if let Some((_, result)) = trial.step().unwrap() {
                break result;
            }
        };
        let cache = &trial.demands[3].cache;
        let first = cache.datasets[0].1.reserved_working_bytes();
        let second = cache.secondary[0].1.engine.reserved_working_bytes();
        assert!(first > 0 && second > 0);
        let used = budget.reserved_bytes();
        trial.remove(3).unwrap();
        assert!(budget.reserved_bytes() <= used - first - second);
        drop(result);
        assert_eq!(budget.reserved_bytes(), 0);
    }

    #[test]
    fn hidden_reclamation_preserves_readers_and_rebuilds_when_visible() {
        let budget = clicksync_core::SharedByteBudget::new(128 * 1024 * 1024);
        let mut trial = CooperativeTrial::with_budget(budget.clone());
        trial.submit(3, request(3, prefix(1024), 1)).unwrap();
        let old = loop {
            if let Some((_, result)) = trial.step().unwrap() {
                break result;
            }
        };
        let expected = old.query(1, 0..1024).unwrap();
        let used = budget.reserved_bytes();
        trial.set_schedule(DemandSchedule::new(&[0]).unwrap());
        trial.reclaim_hidden();
        assert!(budget.reserved_bytes() < used);
        assert_eq!(old.query(1, 0..1024).unwrap(), expected);
        trial.set_schedule(DemandSchedule::new(&[3]).unwrap());
        let restored = loop {
            if let Some((_, result)) = trial.step().unwrap() {
                break result;
            }
        };
        assert_eq!(restored.query(1, 0..1024).unwrap(), expected);
        drop((old, restored, trial));
        assert_eq!(budget.reserved_bytes(), 0);
    }

    #[test]
    fn auxiliary_statistics_match_synchronous_completion_and_keep_it_full() {
        let mut request = request(2, prefix(10_000), 1);
        request.prefix = Arc::new(SessionPrefix {
            phase: CapturePhase::Paused,
            ..(*request.prefix).clone()
        });
        request.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: Some((100.0, 1000.0)),
            options: Default::default(),
        });
        let mut reference = CooperativeTrial::default();
        reference.submit(0, request.clone()).unwrap();
        let expected = loop {
            if let Some((_, result)) = reference.step().unwrap() {
                break result;
            }
        };
        let worker = ChartWorker::spawn();
        worker.submit(request).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let actual = loop {
            if let Some(result) = worker.take_result() {
                break result.unwrap();
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        };
        assert_eq!(actual.stage, ChartStage::Complete);
        assert_eq!(
            actual.datasets[0].statistics,
            expected.datasets[0].statistics
        );
        assert_eq!(
            actual.query(1, 1000..1100).unwrap(),
            expected.query(1, 1000..1100).unwrap()
        );
        assert!(
            worker.take_view_update(0).is_none(),
            "preview cannot regress a consumed completion"
        );
    }

    #[test]
    fn exact_query_reuses_unfiltered_context_for_a_ranged_velocity_chart() {
        let mut trial = CooperativeTrial::default();
        let mut request = request(1, prefix(10_000), 1);
        request.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: Some((100.0, 200.0)),
            options: Default::default(),
        });
        let expected = clicksync_chart::query::query(
            fixed(1, &request.prefix.datasets[0].1, true),
            3000..4000,
            &request.parameters_for(1),
        )
        .unwrap();
        trial.submit(1, request).unwrap();
        let result = loop {
            if let Some((_, result)) = trial.step().unwrap() {
                break result;
            }
        };
        assert_eq!(result.query(1, 3000..4000).unwrap(), expected);
    }

    pub(in crate::chart) fn prefix(count: usize) -> Arc<SessionPrefix> {
        let mut session = Session::default_with_metadata(Default::default()).unwrap();
        session.begin_collecting(100, true, false).unwrap();
        for i in 0..count {
            session
                .append(RawMouseRecord::new(
                    (i % 7) as i32 - 3,
                    (i % 5) as i32 - 2,
                    100 + i as u64 * 1250,
                    i as u64 + 1,
                    i as u64 + 1,
                    RawMouseMovementMode::Relative,
                ))
                .unwrap();
        }
        Arc::new(SessionPrefix {
            generation: 1,
            received_sequence: count as u64,
            received_records: count as u64,
            phase: CapturePhase::Collecting,
            complete: true,
            datasets: vec![(1, Arc::new(session.snapshot().unwrap()))],
        })
    }

    pub(in crate::chart) fn request(
        slot: usize,
        input: Arc<SessionPrefix>,
        id: u64,
    ) -> ChartRequest {
        let metrics = [
            Metric::Trajectory,
            Metric::PathSpeed,
            Metric::Interval,
            Metric::Count(Axis::X),
        ];
        ChartRequest {
            id,
            source_version: 1,
            prefix: input,
            parameters: ChartParameters::new(metrics[slot]),
            dataset_cpi: vec![(1, Some(800.0))],
            secondary_metric: (slot == 3).then_some(Metric::Count(Axis::Y)),
            kind: PlotKind::Lines,
            view: ViewMode::FullSession,
            analysis: None,
        }
    }

    #[test]
    fn new_raw_prefix_publishes_while_old_exact_trend_keeps_advancing() {
        let mut trial = CooperativeTrial::default();
        trial.set_schedule(DemandSchedule::new(&[0]).unwrap());
        trial.set_quota(0, 256).unwrap();
        let mut first = request(0, prefix(8192), 1);
        first.parameters.metric = Metric::Count(Axis::X);
        first.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: None,
            options: crate::product::performance_analysis::PlotOptions {
                trend: true,
                ..Default::default()
            },
        });
        trial.submit(0, first.clone()).unwrap();
        let base = loop {
            assert!(trial.step().unwrap().is_none());
            if let Some((_, base)) = trial.take_preview() {
                break base;
            }
        };
        let second = ChartRequest {
            id: 2,
            prefix: prefix(8320),
            ..first
        };
        trial.submit(0, second.clone()).unwrap();
        let newer = loop {
            // The old trend needs 32 slices; the appended raw layer needs one.
            assert!(trial.step().unwrap().is_none());
            if let Some((_, base)) = trial.take_preview() {
                break base;
            }
        };
        assert_eq!(newer.request.id, 2);
        assert_eq!(newer.datasets[0].scene.state.processed_end, 8320);
        assert_eq!(newer.datasets[0].work.new_record_reads, 128);
        assert!(
            trial.demands[0].cache.trends[0]
                .1
                .engine
                .state()
                .processed_end
                < 8192
        );
        let mut finished = Vec::new();
        let mut upgraded_preview = false;
        for _ in 0..2000 {
            if let Some((_, result)) = trial.step().unwrap() {
                finished.push(result);
            }
            if let Some((_, preview)) = trial.take_preview() {
                if preview.request.id == 2
                    && preview
                        .trend
                        .as_ref()
                        .is_some_and(|trend| trend.request.id == 1)
                {
                    assert_eq!(preview.stage, ChartStage::Base);
                    assert_eq!(preview.datasets[0].scene.state.processed_end, 8320);
                    assert!(
                        preview.datasets[0]
                            .scene
                            .blocks
                            .iter()
                            .any(|block| block.key.kind & (1 << 17) != 0)
                    );
                    upgraded_preview = true;
                }
            }
            if trial.is_idle() {
                break;
            }
        }
        assert!(trial.is_idle());
        assert!(upgraded_preview);
        assert_eq!(
            finished.iter().map(|r| r.request.id).collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(
            finished[0].query(1, 0..8192).unwrap(),
            base.query(1, 0..8192).unwrap()
        );
        let mut fresh = CooperativeTrial::default();
        fresh.submit(0, second).unwrap();
        let reference = loop {
            if let Some((_, result)) = fresh.step().unwrap() {
                break result;
            }
        };
        assert_eq!(
            finished[1].query(1, 0..8320).unwrap(),
            reference.query(1, 0..8320).unwrap()
        );
        assert_eq!(
            finished[1].datasets[0].scene.blocks.len(),
            reference.datasets[0].scene.blocks.len()
        );
        for (actual, expected) in finished[1].datasets[0]
            .scene
            .blocks
            .iter()
            .zip(&reference.datasets[0].scene.blocks)
        {
            assert_eq!(actual.origin, expected.origin);
            assert_eq!(&actual.instances[..], &expected.instances[..]);
        }
    }

    #[test]
    fn continuous_raw_publications_coalesce_trends_without_regression_or_busy_spin() {
        let mut trial = CooperativeTrial::default();
        trial.set_schedule(DemandSchedule::new(&[0]).unwrap());
        trial.set_quota(0, 256).unwrap();
        let mut template = request(0, prefix(4096), 1);
        template.parameters.metric = Metric::Count(Axis::X);
        template.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: None,
            options: crate::product::performance_analysis::PlotOptions { trend: true, ..Default::default() },
        });
        trial.submit(0, template.clone()).unwrap();
        let mut id = 1;
        let mut complete = 0;
        let mut latest = None;
        for _ in 0..4000 {
            if let Some((_, result)) = trial.step().unwrap() {
                assert!(result.request.id > complete);
                complete = result.request.id;
                latest = Some(result);
            }
            if let Some((_, base)) = trial.take_preview()
                && base.request.id == id && id < 100 {
                id += 1;
                trial.submit(0, ChartRequest { id, prefix: prefix(4096 + id as usize * 64), ..template.clone() }).unwrap();
            }
            if trial.is_idle() { break; }
        }
        assert_eq!(id, 100);
        assert!(trial.is_idle(), "bounded latest-pending queue must drain");
        assert_eq!(complete, 100);
        assert_eq!(latest.unwrap().datasets[0].scene.state.processed_end, 10496);
    }

    #[test]
    fn replacement_clears_inflight_trend_and_does_not_publish_old_layer() {
        let mut trial = CooperativeTrial::default();
        trial.set_schedule(DemandSchedule::new(&[0]).unwrap());
        let mut first = request(0, prefix(8192), 1);
        first.parameters.metric = Metric::Count(Axis::X);
        first.analysis = Some(crate::product::performance_analysis::PlotAnalysis {
            range: None,
            options: crate::product::performance_analysis::PlotOptions {
                trend: true,
                ..Default::default()
            },
        });
        trial.submit(0, first.clone()).unwrap();
        loop {
            trial.step().unwrap();
            if trial.take_preview().is_some() {
                break;
            }
        }
        let mut replacement = first;
        replacement.id = 2;
        replacement.source_version = 2;
        replacement.parameters.metric = Metric::Interval;
        trial.submit(0, replacement).unwrap();
        let mut seen_base = false;
        let result = loop {
            let complete = trial.step().unwrap();
            if let Some((_, base)) = trial.take_preview() {
                assert_eq!(base.request.source_version, 2);
                assert!(base.trend.is_none());
                seen_base = true;
            }
            if let Some((_, result)) = complete {
                break result;
            }
        };
        assert!(seen_base);
        assert_eq!(result.request.parameters.metric, Metric::Interval);
        assert_eq!(result.trend.as_ref().unwrap().request.source_version, 2);
        assert_eq!(
            result.trend.as_ref().unwrap().request.parameters.metric,
            Metric::Interval
        );
    }

    #[test]
    fn progressive_delivery_never_rolls_back_to_late_complete_prefix() {
        let mut trial = CooperativeTrial::default();
        trial.submit(0, request(0, prefix(1024), 1)).unwrap();
        let complete = loop {
            if let Some((_, r)) = trial.step().unwrap() {
                break r;
            }
        };
        let mut newer = complete.with_view(2, complete.request.view);
        newer.stage = ChartStage::Base;
        let worker = ChartWorker::spawn();
        {
            let mut mailbox = worker.mailbox.0.lock().unwrap();
            mailbox.demands[0].result = Some(Ok(complete.clone()));
            mailbox.demands[0].preview = Some(Ok(Arc::new(newer)));
        }
        assert_eq!(worker.take_view_update(0).unwrap().1.unwrap().request.id, 2);
        worker.mailbox.0.lock().unwrap().demands[0].result = Some(Ok(complete.clone()));
        assert!(worker.take_view_update(0).is_none());
        worker.mailbox.0.lock().unwrap().demands[0].result = Some(Ok(complete));
        // Legacy consumers still receive fully computed older compatible inputs.
        assert_eq!(
            worker
                .take_view_completion(0)
                .unwrap()
                .1
                .unwrap()
                .request
                .id,
            1
        );
    }

    #[test]
    fn exact_shared_prefix_avoids_rereads_and_append_preserves_old_readers() {
        use clicksync_chart::Metric;
        for metric in [
            Metric::Trajectory,
            Metric::Count(Axis::Y),
            Metric::Interval,
            Metric::PathLength,
        ] {
            let budget = clicksync_core::SharedByteBudget::new(512 * 1024 * 1024);
            let mut trial = CooperativeTrial::with_budget(budget.clone());
            let mut input = request(0, prefix(4096), 1);
            input.parameters.metric = metric;
            trial.submit(0, input.clone()).unwrap();
            let before = loop {
                if let Some((_, r)) = trial.step().unwrap() {
                    break r;
                }
            };
            trial.submit(1, input.clone()).unwrap();
            let shared = loop {
                if let Some((_, r)) = trial.step().unwrap() {
                    break r;
                }
            };
            assert_eq!(shared.datasets[0].work.new_record_reads, 0, "{metric:?}");
            assert!(Arc::ptr_eq(
                &before.datasets[0].geometry[0],
                &shared.datasets[0].geometry[0]
            ));
            let old = before.query(1, 0..4096).unwrap();
            let extended = ChartRequest {
                id: 2,
                prefix: prefix(4600),
                ..input
            };
            trial.submit(1, extended.clone()).unwrap();
            let appended = loop {
                if let Some((_, r)) = trial.step().unwrap() {
                    break r;
                }
            };
            let mut fresh = CooperativeTrial::default();
            fresh.submit(0, extended).unwrap();
            let reference = loop {
                if let Some((_, r)) = fresh.step().unwrap() {
                    break r;
                }
            };
            assert_eq!(
                appended.query(1, 0..4600).unwrap(),
                reference.query(1, 0..4600).unwrap()
            );
            assert_eq!(before.query(1, 0..4096).unwrap(), old);
            assert_eq!(shared.query(1, 0..4096).unwrap(), old);
            assert!(Arc::ptr_eq(
                &before.datasets[0].geometry[0],
                &appended.datasets[0].geometry[0]
            ));
            drop((before, shared, appended, trial));
            assert_eq!(budget.reserved_bytes(), 0);
        }
    }

    #[test]
    fn four_metrics_share_input_complete_fairly_and_reuse_incremental_geometry() {
        let input = prefix(17_000);
        let mut trial = CooperativeTrial::default();
        trial.set_quota(2, 256).unwrap();
        for slot in 0..MAX_DEMANDS {
            trial.submit(slot, request(slot, input.clone(), 1)).unwrap();
        }
        let mut results: [Option<Arc<ChartResult>>; MAX_DEMANDS] = std::array::from_fn(|_| None);
        for turn in 0..1000 {
            if turn < 100 {
                trial
                    .submit(0, request(0, input.clone(), turn as u64 + 2))
                    .unwrap();
            }
            if let Some((slot, result)) = trial.step().unwrap() {
                assert!(Arc::ptr_eq(&result.request.prefix, &input));
                assert_eq!(result.datasets[0].scene.state.processed_end, 17_000);
                results[slot] = Some(result);
            }
            if trial.is_idle() {
                break;
            }
        }
        assert!(trial.is_idle());
        assert!(results.iter().all(Option::is_some));
        let report = trial.report();
        assert!(report.completed.iter().all(|count| *count > 0));
        assert!(report.steps[2] > report.steps[1]);
        assert_eq!(report.discarded, [0; MAX_DEMANDS]);
        assert_eq!(report.maximum_active, 1);
        assert_eq!(report.maximum_pending, MAX_DEMANDS);
        assert!(report.merged[0] > 0);
        assert!(
            trial
                .submit(MAX_DEMANDS, request(0, input.clone(), 200))
                .is_err()
        );
        assert!(trial.submit(0, request(0, input, 1)).is_err());
        let extended = prefix(25_000);
        for slot in 0..MAX_DEMANDS {
            trial
                .submit(slot, request(slot, extended.clone(), 201))
                .unwrap();
        }
        let mut extensions: [Option<Arc<ChartResult>>; MAX_DEMANDS] = std::array::from_fn(|_| None);
        for _ in 0..1000 {
            if let Some((slot, result)) = trial.step().unwrap() {
                extensions[slot] = Some(result);
            }
            if trial.is_idle() {
                break;
            }
        }
        assert!(trial.is_idle());
        for slot in 0..MAX_DEMANDS {
            let before = results[slot].as_ref().unwrap();
            let after = extensions[slot].as_ref().unwrap();
            assert_eq!(after.datasets[0].scene.state.processed_end, 25_000);
            assert!(Arc::ptr_eq(
                &before.datasets[0].geometry[0],
                &after.datasets[0].geometry[0]
            ));
            assert!(
                before.datasets[0].scene.blocks[0]
                    .instances
                    .shares_storage_with(&after.datasets[0].scene.blocks[0].instances)
            );
        }
        trial.remove(1).unwrap();
        assert!(trial.is_idle());
    }

    #[test]
    fn final_bounds_reuse_stable_base_and_trend_blocks() {
        use crate::product::performance_analysis::{PlotAnalysis, PlotOptions};
        let mut trial = CooperativeTrial::default();
        let mut previous: Option<Arc<ChartResult>> = None;
        for (id, count) in [(1, 25_000), (2, 25_128), (3, 25_128)] {
            let mut request = request(3, prefix(count), id);
            request.kind = PlotKind::Points;
            request.analysis = Some(PlotAnalysis {
                range: None,
                options: PlotOptions {
                    lines: false,
                    trend: true,
                    ..Default::default()
                },
            });
            trial.submit(3, request).unwrap();
            let result = (0..1000)
                .find_map(|_| trial.step().unwrap().map(|(_, r)| r))
                .unwrap();
            let dataset = &result.datasets[0];
            let (origin, bounds) = scene_bounds(&dataset.scene);
            assert_eq!(dataset.plot_origin, origin);
            assert_eq!(
                dataset.plot_bounds.map(f64::to_bits),
                bounds.map(f64::to_bits)
            );
            if let Some(previous) = previous {
                let previous = &previous.datasets[0].scene.blocks;
                let changed: usize = dataset
                    .scene
                    .blocks
                    .iter()
                    .filter(|block| !previous.iter().any(|old| Arc::ptr_eq(old, block)))
                    .map(|block| block.instances.len())
                    .sum();
                assert_eq!(dataset.bounds_work.scanned_instances, changed);
                assert!(dataset.bounds_work.reused_blocks > 0);
            }
            if id == 3 {
                assert_eq!(dataset.bounds_work.scanned_instances, 0);
            }
            previous = Some(result);
        }
    }

    #[test]
    fn styled_and_ranged_scenes_reuse_stable_geometry_and_invalidate_only_changed_options() {
        use crate::product::performance_analysis::{PlotAnalysis, PlotOptions};
        let mut trial = CooperativeTrial::default();
        let mut previous: Option<Arc<ChartResult>> = None;
        for (id, count, range, stems) in [
            (1, 25_000, None, true),
            (2, 25_128, None, true),
            (3, 25_128, None, true),
            (4, 25_128, Some((5.0, 2400.0)), true),
            (5, 25_128, Some((5.0, 2400.0)), true),
            (6, 25_128, Some((5.0, 2400.0)), false),
        ] {
            let mut request = request(3, prefix(count), id);
            request.kind = PlotKind::Points;
            request.analysis = Some(PlotAnalysis {
                range,
                options: PlotOptions {
                    lines: true,
                    stems,
                    ..Default::default()
                },
            });
            let mut fresh = CooperativeTrial::default();
            fresh.submit(3, request.clone()).unwrap();
            let expected = (0..1000)
                .find_map(|_| fresh.step().unwrap().map(|(_, r)| r))
                .unwrap();
            trial.submit(3, request).unwrap();
            let actual = (0..1000)
                .find_map(|_| trial.step().unwrap().map(|(_, r)| r))
                .unwrap();
            let instances = |r: &ChartResult| {
                r.datasets[0]
                    .scene
                    .blocks
                    .iter()
                    .flat_map(|b| b.instances.iter().copied())
                    .collect::<Vec<_>>()
            };
            assert_eq!(instances(&actual), instances(&expected));
            assert_eq!(
                actual.datasets[0].plot_bounds.map(f64::to_bits),
                expected.datasets[0].plot_bounds.map(f64::to_bits)
            );
            if let Some(old) = &previous {
                if matches!(id, 2 | 3 | 5) {
                    assert!(Arc::ptr_eq(
                        &old.datasets[0].scene.blocks[0],
                        &actual.datasets[0].scene.blocks[0]
                    ));
                    assert!(Arc::ptr_eq(
                        &old.datasets[0].geometry[0],
                        &actual.datasets[0].geometry[0]
                    ));
                }
                if matches!(id, 3 | 5) {
                    assert_eq!(actual.datasets[0].bounds_work.scanned_instances, 0);
                    assert_eq!(actual.datasets[0].work.new_record_reads, 0);
                }
                if matches!(id, 4 | 6) {
                    assert!(!Arc::ptr_eq(
                        &old.datasets[0].scene.blocks[0],
                        &actual.datasets[0].scene.blocks[0]
                    ));
                }
            }
            previous = Some(actual);
        }
    }

    #[test]
    fn scene_budget_charges_stable_blocks_once_and_retains_leases_for_old_results() {
        let budget = clicksync_core::SharedByteBudget::new(256 * 1024 * 1024);
        let mut trial = CooperativeTrial::with_budget(budget.clone());
        let mut results = Vec::new();
        let mut previous_bytes = 0;
        for (id, count) in [(1, 25_000), (2, 25_128), (3, 25_128)] {
            trial.submit(0, request(0, prefix(count), id)).unwrap();
            let result = (0..1000)
                .find_map(|_| trial.step().unwrap().map(|(_, r)| r))
                .unwrap();
            if id > 1 {
                assert!(
                    budget.reserved_bytes() - previous_bytes < 16 * 1024 * 1024,
                    "a new result reserved the entire immutable history again"
                );
            }
            if id == 3 {
                assert!(budget.reserved_bytes() - previous_bytes < 64 * 1024);
            }
            previous_bytes = budget.reserved_bytes();
            results.push(result);
        }
        trial.remove(0).unwrap();
        assert!(budget.reserved_bytes() > 0);
        drop(results);
        assert_eq!(budget.reserved_bytes(), 0);
    }

    #[test]
    fn removing_one_inflight_view_keeps_other_demands_and_replacement_rejects_old_identity() {
        let input = prefix(10_000);
        let mut trial = CooperativeTrial::default();
        trial.set_quota(0, 256).unwrap();
        for slot in 0..MAX_DEMANDS {
            trial.submit(slot, request(slot, input.clone(), 1)).unwrap();
        }
        assert!(trial.step().unwrap().is_none());
        trial.remove(0).unwrap();
        let mut replacement = request(1, input, 2);
        replacement.source_version = 2;
        trial.submit(1, replacement).unwrap();
        let mut completed = [false; MAX_DEMANDS];
        for _ in 0..1000 {
            if let Some((slot, result)) = trial.step().unwrap() {
                assert_ne!(slot, 0);
                if slot == 1 {
                    assert_eq!(result.request.source_version, 2);
                }
                completed[slot] = true;
            }
            if trial.is_idle() {
                break;
            }
        }
        assert!(trial.is_idle());
        assert_eq!(completed, [false, true, true, true]);
        assert_eq!(trial.report().discarded[0], 1);
    }
}
