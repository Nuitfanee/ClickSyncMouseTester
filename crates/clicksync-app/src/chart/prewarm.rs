//! Speculative exact work runs only in idle ChartWorker turns. Its child budget
//! includes engines, immutable results and readers, and allocates nothing up front.
use super::*;

const LIMIT: usize = 256 * 1024 * 1024;
const ENTRIES: usize = 4;

pub(super) struct Prewarm {
    scheduler: trial::CooperativeTrial,
    budget: Arc<clicksync_core::SharedByteBudget>,
    input: Option<ChartRequest>,
    recent: std::collections::VecDeque<ChartRequest>,
    pending: std::collections::VecDeque<ChartRequest>,
    active: Option<ChartRequest>,
    ready: std::collections::VecDeque<Arc<ChartResult>>,
    sequence: u64,
}

fn same_input(a: &ChartRequest, b: &ChartRequest) -> bool {
    a.source_version == b.source_version
        && a.prefix.generation == b.prefix.generation
        && a.prefix.complete == b.prefix.complete
        && a.prefix.phase == b.prefix.phase
        && a.prefix.datasets.len() == b.prefix.datasets.len()
        && a.prefix
            .datasets
            .iter()
            .zip(&b.prefix.datasets)
            .all(|((ka, a), (kb, b))| ka == kb && Arc::ptr_eq(a, b))
}

fn matches(a: &ChartRequest, b: &ChartRequest) -> bool {
    let mut previous = a.clone();
    previous.view = b.view;
    same_input(a, b) && same_presentation(&previous, b)
}

impl Prewarm {
    pub fn new(parent: Arc<clicksync_core::SharedByteBudget>) -> Self {
        let budget = clicksync_core::SharedByteBudget::child(parent, LIMIT);
        let mut scheduler = trial::CooperativeTrial::with_budget(budget.clone());
        scheduler.defer_statistics = true;
        scheduler.set_schedule(trial::DemandSchedule::new(&[0]).unwrap());
        Self {
            scheduler,
            budget,
            input: None,
            recent: Default::default(),
            pending: Default::default(),
            active: None,
            ready: Default::default(),
            sequence: 0,
        }
    }

    pub fn clear(&mut self) {
        if self.input.is_none()
            && self.active.is_none()
            && self.pending.is_empty()
            && self.ready.is_empty()
        {
            return;
        }
        self.scheduler.remove(0).expect("prewarm slot");
        self.active = None;
        self.pending.clear();
        self.ready.clear();
        self.input = None;
        self.recent.clear();
    }

    pub fn runnable(&self) -> bool {
        self.active.is_some() || !self.pending.is_empty()
    }
    pub fn reserved_bytes(&self) -> usize {
        self.budget.reserved_bytes()
    }

    pub fn observe(&mut self, request: &ChartRequest) {
        if request.prefix.phase == CapturePhase::Collecting
            || request.prefix.phase == CapturePhase::Draining
        {
            return;
        }
        if self
            .input
            .as_ref()
            .is_some_and(|old| !same_input(old, request))
        {
            self.clear();
        }
        self.recent.retain(|old| {
            old.source_version == request.source_version
                && old.prefix.generation == request.prefix.generation
        });
        // Store preferences against the current immutable input, not historical
        // snapshots that would unnecessarily pin old capture chunks.
        for old in &mut self.recent {
            old.prefix = request.prefix.clone();
        }
        let mut candidates = self.recent.iter().take(2).cloned().collect::<Vec<_>>();
        for index in [0, 1, 5] {
            let metric = crate::product::METRICS[index].0;
            let mut related = request.clone();
            related.parameters.metric = metric;
            related.parameters.histogram = None;
            related.secondary_metric = None;
            related.kind = PlotKind::Points;
            if let Some(analysis) = &mut related.analysis {
                analysis.options =
                    crate::product::performance_analysis::PlotOptions::for_metric(index);
            }
            candidates.push(related);
        }
        self.input = Some(request.clone());
        self.pending.clear();
        for candidate in candidates {
            if self.pending.len() == ENTRIES {
                break;
            }
            if !matches(&candidate, request)
                && self
                    .active
                    .as_ref()
                    .is_none_or(|active| !matches(active, &candidate))
                && !self
                    .ready
                    .iter()
                    .any(|result| matches(&result.request, &candidate))
                && !self.pending.iter().any(|old| matches(old, &candidate))
            {
                self.pending.push_back(candidate);
            }
        }
        self.recent.retain(|old| !matches(old, request));
        self.recent.push_front(request.clone());
        self.recent.truncate(2);
    }

    pub fn find(&mut self, request: &ChartRequest) -> Option<Arc<ChartResult>> {
        let index = self
            .ready
            .iter()
            .position(|result| matches(&result.request, request))?;
        let result = self.ready.remove(index)?;
        self.ready.push_front(result.clone());
        Some(result)
    }

    pub fn step(&mut self, capture: &AtomicBool) {
        if capture.load(Ordering::Acquire) {
            self.clear();
            return;
        }
        if self.active.is_none() {
            let Some(mut request) = self.pending.pop_front() else {
                return;
            };
            while self.ready.len() >= ENTRIES {
                self.ready.pop_back();
            }
            self.sequence += 1;
            request.id = self.sequence;
            self.scheduler
                .receive_latest(0, &request, &mut Some(request.clone()));
            self.active = Some(request);
        }
        if let Some((_, _, answer)) = self.scheduler.step_completion(capture) {
            if let Ok(result) = answer {
                self.ready.push_front(result);
            }
            // Speculation failure is not a visible chart failure and is never
            // retried in a busy loop. Foreground admission remains independent.
            self.scheduler.remove(0).expect("prewarm slot");
            self.active = None;
        }
        drop(self.scheduler.take_preview());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_idle_warmup_is_bounded_exact_and_capture_cancels_it() {
        let budget = clicksync_core::SharedByteBudget::new(512 * 1024 * 1024);
        let mut warm = Prewarm::new(budget.clone());
        assert_eq!(budget.reserved_bytes(), 0);
        let mut request = trial::tests::request(0, trial::tests::prefix(4096), 1);
        request.prefix = Arc::new(SessionPrefix {
            phase: CapturePhase::Paused,
            ..(*request.prefix).clone()
        });
        warm.observe(&request);
        let cancelled = AtomicBool::new(false);
        for _ in 0..2000 {
            warm.step(&cancelled);
            if !warm.runnable() {
                break;
            }
        }
        assert!(!warm.runnable());
        assert!(!warm.ready.is_empty());
        assert!(warm.reserved_bytes() <= LIMIT);
        let target = warm.ready[0].request.clone();
        let reader = warm.find(&target).unwrap();
        let mut exact = trial::CooperativeTrial::default();
        exact.submit(0, target.clone()).unwrap();
        let reference = loop {
            if let Some((_, r)) = exact.step().unwrap() {
                break r;
            }
        };
        assert_eq!(
            reader.query(1, 0..4096).unwrap(),
            reference.query(1, 0..4096).unwrap()
        );
        let mut changed = target.clone();
        changed.source_version += 1;
        assert!(warm.find(&changed).is_none());
        warm.step(&AtomicBool::new(true));
        assert!(!warm.runnable());
        assert!(warm.find(&target).is_none());
        assert!(budget.reserved_bytes() > 0);
        drop(reader);
        assert_eq!(budget.reserved_bytes(), 0);
    }
}
