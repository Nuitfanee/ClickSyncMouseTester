//! One report-rate owner publishes metrics and history from certified source observations.
use clicksync_capture::polling::{Observation, Phase, Reader as CountReader};
use clicksync_chart::analysis::polling::{HistoryPoint, PollingMetrics, PollingMode, RateStatus};
use clicksync_chart::analysis::polling_counts::CountEngine;
mod timer;
use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(crate) const SAMPLE_HZ: u32 = 120;
const MAX_OBSERVATION_AGE: Duration = Duration::from_millis(50);

fn sample_interval() -> Duration {
    Duration::from_secs_f64(1.0 / f64::from(SAMPLE_HZ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owner {
    receiver: u64,
    generation: u64,
    reset: u64,
    mode: PollingMode,
}

#[derive(Clone)]
pub(crate) struct Request {
    pub receiver: u64,
    pub generation: u64,
    pub reset: u64,
    pub mode: PollingMode,
    pub source: CountReader,
    pub running: bool,
    pub revision: u64,
}

impl Request {
    fn owner(&self) -> Owner {
        Owner {
            receiver: self.receiver,
            generation: self.generation,
            reset: self.reset,
            mode: self.mode,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Frame {
    owner: Owner,
    pub history: Arc<[HistoryPoint]>,
    pub metrics: PollingMetrics,
    pub logical_ms: f64,
    pub revision: u64,
    pub source_sequence: u64,
    pub observed_at: Option<Instant>,
    pub running: bool,
    pub observation: u64,
    #[cfg(any(test, feature = "ui-restoration-probe"))]
    pub processed: usize,
    #[cfg(any(test, feature = "ui-restoration-probe"))]
    pub rate_window: Option<(
        clicksync_core::polling::CountObservation,
        clicksync_core::polling::CountObservation,
    )>,
    #[cfg(any(test, feature = "ui-restoration-probe"))]
    pub sample_hz: u32,
    #[cfg(any(test, feature = "ui-restoration-probe"))]
    pub high_resolution_timer: bool,
    #[cfg(any(test, feature = "ui-restoration-probe"))]
    pub execution_intervals_ms: Arc<[f64]>,
}

impl Frame {
    pub fn fresh(&self, now: Instant) -> bool {
        self.observed_at
            .is_some_and(|at| now.saturating_duration_since(at) <= MAX_OBSERVATION_AGE)
    }
    pub fn identity(&self) -> (u64, u64) {
        (self.owner.generation, self.owner.reset)
    }

    pub fn belongs_to(&self, receiver: u64, generation: u64, reset: u64) -> bool {
        self.owner.receiver == receiver
            && self.owner.generation == generation
            && self.owner.reset == reset
    }
}

#[derive(Clone)]
pub(crate) struct Reader(Arc<Mutex<Mailbox>>);

impl Reader {
    pub fn latest(&self) -> Option<Arc<Frame>> {
        self.0.lock().unwrap().latest.clone()
    }

    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Default)]
struct Mailbox {
    request: Option<Request>,
    latest: Option<Arc<Frame>>,
    epoch: u64,
    state_epoch: u64,
    closing: bool,
}

#[derive(Default)]
struct State {
    owner: Option<Owner>,
    engine: CountEngine,
    observation: u64,
    last_sequence: u64,
    observed_at: Option<Instant>,
    history: Arc<[HistoryPoint]>,
    processed: usize,
    active_segment: u64,
    waiting_since: Option<Instant>,
}

impl State {
    fn sample(&mut self, request: &Request, point: Option<Observation>, now: Instant) -> Frame {
        if self.owner != Some(request.owner()) {
            *self = Self::default();
            self.owner = Some(request.owner());
        }
        let status = request.source.status();
        let running = request.running
            && status.as_ref().is_some_and(|s| {
                s.generation == request.generation && s.phase == Phase::Collecting
            });
        if running {
            let segment = status.as_ref().unwrap().segment;
            if self.active_segment != segment {
                self.active_segment = segment;
                self.waiting_since = Some(now);
                self.observed_at = None;
                self.engine.unavailable(RateStatus::WarmingUp);
            }
            if let Some(p) = point.filter(|p| {
                p.count.generation == request.generation
                    && status
                        .as_ref()
                        .is_some_and(|s| s.segment == p.count.segment)
                    && p.count.sequence > self.last_sequence
            }) {
                self.last_sequence = p.count.sequence;
                self.observed_at = Some(p.observed);
                self.processed = p.count.total as usize;
                if now.saturating_duration_since(p.observed) <= MAX_OBSERVATION_AGE {
                    if self.engine.observe(p.count)
                        && self.engine.metrics().status == RateStatus::Valid
                    {
                        self.history = self.engine.history().iter().copied().collect();
                    }
                } else {
                    self.engine.unavailable(RateStatus::Delayed);
                }
            }
            if self
                .observed_at
                .or(self.waiting_since)
                .is_some_and(|t| now.saturating_duration_since(t) > MAX_OBSERVATION_AGE)
            {
                self.engine.unavailable(RateStatus::Delayed);
            }
        }
        if request.running && status.as_ref().is_some_and(|s| s.error.is_some()) {
            self.engine.unavailable(RateStatus::Incomplete);
        }
        self.observation += 1;
        Frame {
            owner: request.owner(),
            history: self.history.clone(),
            metrics: self.engine.metrics().clone(),
            logical_ms: self.engine.logical_ms(),
            revision: request.revision,
            source_sequence: self.last_sequence,
            observed_at: self.observed_at,
            running: running
                && matches!(
                    self.engine.metrics().status,
                    RateStatus::Valid | RateStatus::WarmingUp
                ),
            observation: self.observation,
            #[cfg(any(test, feature = "ui-restoration-probe"))]
            processed: self.processed,
            #[cfg(any(test, feature = "ui-restoration-probe"))]
            rate_window: self.engine.rate_window(),
            #[cfg(any(test, feature = "ui-restoration-probe"))]
            sample_hz: SAMPLE_HZ,
            #[cfg(any(test, feature = "ui-restoration-probe"))]
            high_resolution_timer: false,
            #[cfg(any(test, feature = "ui-restoration-probe"))]
            execution_intervals_ms: Arc::from([]),
        }
    }
}

pub(crate) struct Worker {
    mailbox: Arc<Mutex<Mailbox>>,
    wake: Arc<timer::Waiter>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn spawn() -> Self {
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let wake = Arc::new(timer::Waiter::new());
        let shared = mailbox.clone();
        let signal = wake.clone();
        let thread = thread::Builder::new()
            .name("clicksync-polling-history".into())
            .spawn(move || {
                let mut state = State::default();
                let mut deadline = Instant::now();
                let mut epoch = 0;
                let mut state_epoch = 0;
                #[cfg(any(test, feature = "ui-restoration-probe"))]
                let mut executions = std::collections::VecDeque::with_capacity(4096);
                loop {
                    let (request, ticket) = loop {
                        let slot = shared.lock().unwrap();
                        if slot.closing {
                            return;
                        }
                        if slot.epoch != epoch {
                            epoch = slot.epoch;
                            deadline = Instant::now();
                            #[cfg(any(test, feature = "ui-restoration-probe"))]
                            executions.clear();
                        }
                        if state_epoch != slot.state_epoch {
                            state = State::default();
                            state_epoch = slot.state_epoch;
                        }
                        let Some(request) = slot.request.as_ref() else {
                            drop(slot);
                            signal.wait(None);
                            continue;
                        };
                        if !request.running
                            && slot.latest.as_ref().is_some_and(|frame| !frame.running)
                        {
                            drop(slot);
                            signal.wait(None);
                            continue;
                        }
                        let now = Instant::now();
                        if now >= deadline {
                            break (request.clone(), slot.epoch);
                        }
                        drop(slot);
                        signal.wait(Some(deadline));
                    };
                    let now = Instant::now();
                    let point = request.source.latest();
                    let frame = state.sample(&request, point, now);
                    #[cfg(any(test, feature = "ui-restoration-probe"))]
                    let frame = {
                        if executions.len() == 4096 {
                            executions.pop_front();
                        }
                        executions.push_back(now);
                        Frame {
                            high_resolution_timer: signal.high_resolution,
                            execution_intervals_ms: executions
                                .iter()
                                .zip(executions.iter().skip(1))
                                .map(|(a, b)| b.duration_since(*a).as_secs_f64() * 1000.0)
                                .collect(),
                            ..frame
                        }
                    };
                    // Build the frame (including probe arrays) before taking the UI mailbox.
                    let frame = Arc::new(frame);
                    let retired = {
                        let mut slot = shared.lock().unwrap();
                        if slot.epoch == ticket && !slot.closing {
                            slot.latest.replace(frame)
                        } else {
                            None
                        }
                    };
                    drop(retired);
                    deadline = next_deadline(deadline, sample_interval(), Instant::now());
                }
            })
            .expect("polling history worker");
        Self {
            mailbox,
            wake,
            thread: Some(thread),
        }
    }

    pub fn reader(&self) -> Reader {
        Reader(self.mailbox.clone())
    }

    pub fn configure(&self, request: Request) {
        let mut slot = self.mailbox.lock().unwrap();
        let replaced = slot.request.as_ref().is_none_or(|old| {
            old.owner() != request.owner() || !old.source.same_source(&request.source)
        });
        let wake = slot.request.as_ref().is_none_or(|old| {
            replaced || old.revision != request.revision || old.running != request.running
        });
        if replaced {
            slot.state_epoch += 1;
        }
        if wake {
            slot.epoch += 1;
            slot.latest = None;
        }
        slot.request = Some(request);
        if wake {
            self.wake.notify();
        }
    }

    pub fn clear(&self, receiver: u64) {
        let mut slot = self.mailbox.lock().unwrap();
        if slot
            .request
            .as_ref()
            .is_some_and(|r| r.receiver == receiver)
        {
            slot.request = None;
            slot.latest = None;
            slot.epoch += 1;
            slot.state_epoch += 1;
            self.wake.notify();
        }
    }

    pub fn shutdown(&mut self) {
        {
            let mut slot = self.mailbox.lock().unwrap();
            slot.closing = true;
            slot.request = None;
            slot.latest = None;
        }
        self.wake.notify();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn next_deadline(previous: Instant, interval: Duration, now: Instant) -> Instant {
    let late = now.saturating_duration_since(previous).as_secs_f64();
    previous + interval.mul_f64((late / interval.as_secs_f64()).floor() + 1.0)
}

#[cfg(test)]
impl Frame {
    pub fn for_test(generation: u64, reset: u64, time: f64, rate: f64) -> Self {
        Self {
            owner: Owner {
                receiver: 1,
                generation,
                reset,
                mode: PollingMode::MotionReportRate,
            },
            history: Arc::from([HistoryPoint {
                logical_ms: time,
                observed_ms: time,
                rate,
                segment: 1,
            }]),
            metrics: PollingMetrics {
                current_rate: Some(rate as i32),
                status: RateStatus::Valid,
                ..Default::default()
            },
            logical_ms: time,
            revision: 0,
            source_sequence: 1,
            observed_at: Some(Instant::now()),
            running: true,
            observation: 1,
            processed: 1,
            rate_window: None,
            sample_hz: SAMPLE_HZ,
            high_resolution_timer: false,
            execution_intervals_ms: Arc::from([]),
        }
    }
}

#[cfg(test)]
mod count_tests {
    use super::*;
    use clicksync_capture::{polling::Command, runtime::CaptureRuntime};
    use clicksync_core::{polling::CountObservation, protocol::CaptureSource};
    fn fixture() -> (CaptureRuntime, Request) {
        let (mut runtime, _) = CaptureRuntime::spawn(true).unwrap();
        runtime
            .polling_command(
                Command::Start {
                    generation: 1,
                    device: 1,
                    source: CaptureSource::Replay {
                        records_per_device: 8000,
                        reports_per_second: 8000,
                        real_time: false,
                    },
                },
                runtime.shared().permit.ticket(),
            )
            .unwrap();
        let request = Request {
            receiver: 1,
            generation: 1,
            reset: 0,
            mode: PollingMode::MotionReportRate,
            source: runtime.polling_reader(),
            running: true,
            revision: 0,
        };
        (runtime, request)
    }
    fn point(time: u64, observed: Instant) -> Observation {
        Observation {
            count: CountObservation {
                generation: 1,
                segment: 1,
                sequence: time + 1,
                ticks: time * 1000,
                frequency: 1_000_000,
                started_ticks: 0,
                paused_ticks: 0,
                total: time,
                motion: time,
            },
            observed,
        }
    }
    fn warm(state: &mut State, r: &Request, now: Instant) -> Frame {
        for t in (0..1000).step_by(10) {
            state.sample(r, Some(point(t, now)), now);
        }
        state.sample(r, Some(point(1000, now)), now)
    }
    #[test]
    fn duplicate_stale_and_recovered_observations_do_not_create_burst_peaks() {
        let (_runtime, r) = fixture();
        let now = Instant::now();
        let mut state = State::default();
        let valid = warm(&mut state, &r, now);
        assert_eq!(valid.metrics.current_rate, Some(1000));
        let repeat = state.sample(&r, Some(point(1000, now)), now);
        assert!(Arc::ptr_eq(&valid.history, &repeat.history));
        assert_eq!(valid.metrics, repeat.metrics);
        let late = state.sample(&r, None, now + Duration::from_millis(51));
        assert_eq!(late.metrics.status, RateStatus::Delayed);
        assert_eq!(late.metrics.current_rate, None);
        let recovered = state.sample(&r, Some(point(1100, now)), now);
        assert_eq!(recovered.metrics.status, RateStatus::Delayed);
        assert_eq!(recovered.metrics.peak_rate, 1000);
        let warming = state.sample(&r, Some(point(1110, now)), now);
        assert_eq!(warming.metrics.status, RateStatus::WarmingUp);
    }
    #[test]
    fn pause_resume_and_old_segments_preserve_only_the_frozen_result() {
        let (mut runtime, mut r) = fixture();
        let now = Instant::now();
        let mut state = State::default();
        let live = warm(&mut state, &r, now);
        r.running = false;
        r.revision = 1;
        let paused = state.sample(&r, Some(point(1010, now)), now);
        assert_eq!(paused.metrics, live.metrics);
        assert!(Arc::ptr_eq(&paused.history, &live.history));
        runtime.polling_command(Command::Pause, 0).unwrap();
        runtime
            .polling_command(Command::Resume, runtime.shared().permit.ticket())
            .unwrap();
        r.running = true;
        r.revision = 2;
        let rejected = state.sample(&r, Some(point(1020, now)), now);
        assert_eq!(rejected.source_sequence, 1001);
        assert_eq!(rejected.metrics.status, RateStatus::WarmingUp);
        let mut fresh = point(5000, now);
        fresh.count.segment = 2;
        fresh.count.started_ticks = 5_000_000;
        fresh.count.paused_ticks = 4_000_000;
        fresh.count.total = 0;
        fresh.count.motion = 0;
        let resumed = state.sample(&r, Some(fresh), now);
        assert_eq!(resumed.logical_ms, 1000.0);
        assert_eq!(resumed.metrics.peak_rate, 1000);
        r.reset = 1;
        r.generation = 2;
        let retired = state.sample(&r, Some(fresh), now);
        assert_eq!(retired.source_sequence, 0);
        assert!(retired.history.is_empty());
        assert!(!retired.belongs_to(1, 1, 0));
    }
    #[test]
    fn silence_and_window_endpoints_use_cumulative_counts_not_display_queries() {
        let (_runtime, r) = fixture();
        let now = Instant::now();
        let mut state = State::default();
        warm(&mut state, &r, now);
        let mut last = None;
        for t in (1010..=1310).step_by(10) {
            let mut p = point(t, now);
            p.count.total = 1000;
            p.count.motion = 1000;
            last = Some(state.sample(&r, Some(p), now));
        }
        let frame = last.unwrap();
        assert_eq!(frame.metrics.current_rate, Some(0));
        assert_eq!(frame.processed, 1000);
        assert_eq!(frame.sample_hz, 120);
        assert!(!frame.high_resolution_timer);
        assert!(frame.execution_intervals_ms.is_empty());
        let (a, b) = frame.rate_window.unwrap();
        assert_eq!(a.motion, b.motion);
        assert_eq!(frame.metrics.peak_rate, 1000);
    }

    #[test]
    fn coalesced_pauses_use_source_totals_without_a_ui_pause_configuration() {
        let (mut runtime, r) = fixture();
        let now = Instant::now();
        let mut state = State::default();
        let original = warm(&mut state, &r, now);
        for _ in 0..2 {
            runtime.polling_command(Command::Pause, 0).unwrap();
            runtime
                .polling_command(Command::Resume, runtime.shared().permit.ticket())
                .unwrap();
        }
        // Neither paused configuration nor segment 2 was sampled.
        let mut fresh = point(5000, now);
        fresh.count.segment = 3;
        fresh.count.started_ticks = 5_000_000;
        fresh.count.paused_ticks = 4_000_000;
        fresh.count.total = 0;
        fresh.count.motion = 0;
        let resumed = state.sample(&r, Some(fresh), now);
        assert_eq!(resumed.logical_ms, original.logical_ms);
        assert_eq!(resumed.metrics.status, RateStatus::WarmingUp);
        assert_eq!(resumed.metrics.peak_rate, original.metrics.peak_rate);
        assert_eq!(resumed.revision, original.revision);
    }
    #[test]
    fn mailbox_retires_receivers_sources_and_revisions_without_reusing_publications() {
        let (_runtime, mut r) = fixture();
        let mut worker = Worker::spawn();
        worker.configure(r.clone());
        let initial = worker.mailbox.lock().unwrap().state_epoch;
        r.revision += 1;
        worker.configure(r.clone());
        assert_eq!(worker.mailbox.lock().unwrap().state_epoch, initial);
        r.receiver = 2;
        worker.configure(r.clone());
        assert!(worker.mailbox.lock().unwrap().state_epoch > initial);
        let epoch = worker.mailbox.lock().unwrap().state_epoch;
        r.source = CountReader::new(Arc::new(clicksync_capture::CaptureShared::default()));
        worker.configure(r.clone());
        assert!(worker.mailbox.lock().unwrap().state_epoch > epoch);
        worker.clear(1);
        assert!(worker.mailbox.lock().unwrap().request.is_some());
        worker.clear(2);
        assert!(worker.reader().latest().is_none());
        assert!(worker.mailbox.lock().unwrap().request.is_none());
        worker.shutdown();
    }

    #[test]
    fn paused_worker_sleeps_and_rejects_retired_receiver_publications() {
        let (_runtime, mut r) = fixture();
        r.running = false;
        let mut worker = Worker::spawn();
        let reader = worker.reader();
        let wait = |receiver, revision| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if let Some(f) = reader.latest()
                    && f.belongs_to(receiver, 1, 0)
                    && f.revision == revision
                {
                    break f;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
        };
        worker.configure(r.clone());
        let frozen = wait(1, 0);
        assert!(!frozen.running);
        thread::sleep(Duration::from_millis(30));
        assert!(Arc::ptr_eq(&frozen, &reader.latest().unwrap()));
        worker.clear(1);
        assert!(reader.latest().is_none());
        r.receiver = 2;
        r.revision = 1;
        worker.configure(r);
        let current = wait(2, 1);
        assert_eq!(current.observation, 1);
        assert!(!current.belongs_to(1, 1, 0));
        worker.shutdown();
        assert!(reader.latest().is_none());
    }
}
