//! Local-only count capture control and source-owned cumulative publication.
use crate::CaptureShared;
use clicksync_core::{polling::CountObservation, protocol::CaptureSource};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Debug)]
pub enum Command {
    Start {
        generation: u64,
        device: u32,
        source: CaptureSource,
    },
    Pause,
    Resume,
    Stop,
    Reset {
        generation: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Collecting,
    Paused,
    Stopped,
    Faulted,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub generation: u64,
    pub device: u32,
    pub phase: Phase,
    pub segment: u64,
    pub ticks: u64,
    pub frequency: u64,
    pub disconnected: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Ack {
    pub generation: u64,
    pub ticks: u64,
    pub frequency: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Observation {
    pub count: CountObservation,
    pub observed: Instant,
}

#[derive(Default)]
pub struct Publication {
    pub(crate) requested: AtomicBool,
    status: Mutex<Option<Status>>,
    latest: Mutex<Option<Observation>>,
}

impl Publication {
    pub fn status(&self) -> Option<Status> {
        self.status.lock().unwrap().clone()
    }
    pub fn latest(&self) -> Option<Observation> {
        *self.latest.lock().unwrap()
    }
    pub fn request(&self) -> bool {
        !self.requested.swap(true, Ordering::AcqRel)
    }
    pub fn cancel_request(&self) {
        self.requested.store(false, Ordering::Release);
    }
    fn set_status(&self, status: Option<Status>) {
        *self.status.lock().unwrap() = status;
    }
    fn clear(&self) {
        *self.latest.lock().unwrap() = None;
        self.cancel_request();
    }
}

#[derive(Clone)]
pub struct Reader(pub(crate) Arc<CaptureShared>);
impl Reader {
    pub fn new(shared: Arc<CaptureShared>) -> Self {
        Self(shared)
    }
    pub fn latest(&self) -> Option<Observation> {
        let value = self.0.polling.latest();
        crate::platform::request_counts(&self.0);
        value
    }
    pub fn status(&self) -> Option<Status> {
        self.0.polling.status()
    }
    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub(crate) struct Counter {
    shared: Arc<CaptureShared>,
    status: Option<Status>,
    ticket: u64,
    total: u64,
    motion: u64,
    sequence: u64,
    started: u64,
    paused_ticks: u64,
    retired_generation: u64,
}

impl Counter {
    pub fn new(shared: Arc<CaptureShared>) -> Self {
        Self {
            shared,
            status: None,
            ticket: 0,
            total: 0,
            motion: 0,
            sequence: 0,
            started: 0,
            paused_ticks: 0,
            retired_generation: 0,
        }
    }
    pub fn selected(&self) -> Option<u32> {
        self.status.as_ref().map(|s| s.device)
    }
    pub fn active(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.phase == Phase::Collecting)
            && self.shared.permit.allows(self.ticket)
    }
    pub fn control(
        &mut self,
        command: &Command,
        ticket: u64,
        ticks: u64,
        frequency: u64,
    ) -> io::Result<Ack> {
        let error = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        match command {
            Command::Start {
                generation, device, ..
            } => {
                if *generation <= self.retired_generation
                    || *generation <= self.shared.generation.load(Ordering::Acquire)
                    || self.status.as_ref().is_some_and(|s| {
                        *generation <= s.generation || s.phase == Phase::Collecting
                    })
                    || !self.shared.permit.allows(ticket)
                {
                    return Err(error(
                        "polling start requires a fresh generation and current permission",
                    ));
                }
                self.status = Some(Status {
                    generation: *generation,
                    device: *device,
                    phase: Phase::Collecting,
                    segment: 1,
                    ticks,
                    frequency,
                    disconnected: false,
                    error: None,
                });
                self.sequence = 0;
                self.paused_ticks = 0;
                self.start_segment(ticket, ticks);
            }
            Command::Resume => {
                let status = self
                    .status
                    .as_mut()
                    .ok_or_else(|| error("no polling session"))?;
                if status.phase != Phase::Paused || !self.shared.permit.allows(ticket) {
                    return Err(error(
                        "polling resume requires a complete paused session and current permission",
                    ));
                }
                self.paused_ticks += ticks - status.ticks;
                status.phase = Phase::Collecting;
                status.segment += 1;
                status.ticks = ticks;
                self.start_segment(ticket, ticks);
            }
            Command::Pause | Command::Stop => {
                if let Some(status) = &mut self.status {
                    match (command, status.phase) {
                        (Command::Pause, Phase::Collecting) => {
                            status.phase = Phase::Paused;
                            status.ticks = ticks;
                        }
                        (Command::Stop, Phase::Collecting | Phase::Paused) => {
                            status.phase = Phase::Stopped;
                            status.ticks = ticks;
                        }
                        _ => {}
                    }
                }
            }
            Command::Reset { generation } => {
                if *generation < self.retired_generation
                    || self
                        .status
                        .as_ref()
                        .is_some_and(|s| *generation <= s.generation)
                {
                    return Err(error("polling reset requires a newer generation"));
                }
                self.retired_generation = self.retired_generation.max(*generation);
                self.status = None;
                self.shared.polling.clear();
                self.shared.polling.set_status(None);
                return Ok(Ack {
                    generation: *generation,
                    ticks,
                    frequency,
                });
            }
        }
        self.shared.polling.set_status(self.status.clone());
        let generation = self.status.as_ref().map_or(0, |s| s.generation);
        Ok(Ack {
            generation,
            ticks,
            frequency,
        })
    }
    fn start_segment(&mut self, ticket: u64, ticks: u64) {
        self.ticket = ticket;
        self.total = 0;
        self.motion = 0;
        self.started = ticks;
        self.shared.polling.clear();
    }
    pub fn report(&mut self, device: u32, dx: i32, dy: i32) {
        if self.active() && self.selected() == Some(device) {
            self.total += 1;
            self.motion += u64::from(dx != 0 || dy != 0);
        }
    }
    pub fn fault(&mut self, error: String, disconnected: bool) {
        if let Some(status) = &mut self.status {
            if matches!(status.phase, Phase::Stopped | Phase::Faulted) {
                return;
            }
            status.phase = Phase::Faulted;
            status.error = Some(error);
            status.disconnected = disconnected;
            self.shared.polling.set_status(self.status.clone());
        }
    }
    pub fn observe(&mut self, ticks: u64, frequency: u64) {
        if !self.active() {
            self.shared.polling.cancel_request();
            return;
        }
        let status = self.status.as_ref().unwrap();
        self.sequence += 1;
        if let Ok(mut latest) = self.shared.polling.latest.try_lock() {
            *latest = Some(Observation {
                count: CountObservation {
                    generation: status.generation,
                    segment: status.segment,
                    sequence: self.sequence,
                    ticks,
                    frequency,
                    started_ticks: self.started,
                    paused_ticks: self.paused_ticks,
                    total: self.total,
                    motion: self.motion,
                },
                observed: Instant::now(),
            });
        }
        self.shared.polling.cancel_request();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn start(generation: u64) -> Command {
        Command::Start {
            generation,
            device: 1,
            source: CaptureSource::RawInput,
        }
    }
    #[test]
    fn counter_selection_permission_segments_and_faults_are_isolated() {
        let shared = Arc::new(CaptureShared::default());
        let mut counter = Counter::new(shared.clone());
        let ticket = shared.permit.ticket();
        counter.control(&start(1), ticket, 1000, 1000).unwrap();
        for _ in 0..100 {
            counter.report(1, 1, 0);
            counter.report(1, 0, 0);
            counter.report(2, 1, 1);
        }
        counter.observe(1100, 1000);
        let first = shared.polling.latest().unwrap();
        assert_eq!((first.count.total, first.count.motion), (200, 100));
        assert_eq!(shared.queued.load(Ordering::Acquire), 0);
        shared.permit.set(false);
        counter.report(1, 1, 0);
        counter.control(&Command::Pause, 0, 1101, 1000).unwrap();
        shared.permit.set(true);
        assert!(
            counter
                .control(&Command::Resume, ticket, 1200, 1000)
                .is_err()
        );
        counter
            .control(&Command::Resume, shared.permit.ticket(), 1200, 1000)
            .unwrap();
        assert!(shared.polling.latest().is_none());
        counter.report(1, 1, 0);
        counter.observe(1210, 1000);
        let next = shared.polling.latest().unwrap().count;
        assert_eq!((next.segment, next.total, next.motion), (2, 1, 1));
        assert!(next.sequence > first.count.sequence);
        counter.fault("disconnected".into(), true);
        counter.report(1, 1, 0);
        assert!(
            counter
                .control(&Command::Resume, shared.permit.ticket(), 1250, 1000)
                .is_err()
        );
        assert_eq!(shared.polling.status().unwrap().phase, Phase::Faulted);
        counter
            .control(&Command::Reset { generation: 2 }, 0, 1300, 1000)
            .unwrap();
        assert!(shared.polling.status().is_none());
        assert!(shared.polling.latest().is_none());
        assert!(
            counter
                .control(&start(1), shared.permit.ticket(), 1400, 1000)
                .is_err()
        );
        assert!(
            counter
                .control(&start(2), shared.permit.ticket(), 1400, 1000)
                .is_err()
        );
        counter
            .control(&start(3), shared.permit.ticket(), 1400, 1000)
            .unwrap();
        counter.control(&Command::Stop, 0, 1500, 1000).unwrap();
        counter.control(&Command::Pause, 0, 1510, 1000).unwrap();
        assert!(
            counter
                .control(&Command::Resume, shared.permit.ticket(), 1520, 1000)
                .is_err()
        );
        counter.fault("removed after stop".into(), true);
        assert_eq!(shared.polling.status().unwrap().phase, Phase::Stopped);
    }
    #[test]
    fn rejected_start_preserves_current_counts_and_identity() {
        let shared = Arc::new(CaptureShared::default());
        let mut counter = Counter::new(shared.clone());
        counter
            .control(&start(1), shared.permit.ticket(), 0, 1000)
            .unwrap();
        counter.report(1, 1, 0);
        assert!(
            counter
                .control(&start(2), shared.permit.ticket(), 1, 1000)
                .is_err()
        );
        counter.observe(2, 1000);
        assert_eq!(shared.polling.latest().unwrap().count.generation, 1);
        assert_eq!(shared.polling.latest().unwrap().count.total, 1);
    }

    #[test]
    fn pauses_are_source_owned_even_when_no_observation_is_consumed() {
        let shared = Arc::new(CaptureShared::default());
        let mut counter = Counter::new(shared.clone());
        let ticket = shared.permit.ticket();
        counter.control(&start(1), ticket, 100, 1000).unwrap();
        counter.control(&Command::Pause, 0, 200, 1000).unwrap();
        counter.control(&Command::Pause, 0, 250, 1000).unwrap();
        counter
            .control(&Command::Resume, ticket, 300, 1000)
            .unwrap();
        counter.control(&Command::Pause, 0, 310, 1000).unwrap();
        counter
            .control(&Command::Resume, ticket, 400, 1000)
            .unwrap();
        counter.observe(410, 1000);
        let p = shared.polling.latest().unwrap().count;
        assert_eq!((p.segment, p.started_ticks, p.paused_ticks), (3, 400, 190));
        assert_eq!(p.ticks - p.paused_ticks, 220);
    }

    #[test]
    fn unexpected_source_exit_faults_but_sealed_results_survive() {
        for stopped in [false, true] {
            let shared = Arc::new(CaptureShared::default());
            let mut counter = Counter::new(shared.clone());
            counter
                .control(&start(1), shared.permit.ticket(), 0, 1000)
                .unwrap();
            if stopped {
                counter.control(&Command::Stop, 0, 100, 1000).unwrap();
            }
            drop(counter);
            assert_eq!(
                shared.polling.status().unwrap().phase,
                if stopped {
                    Phase::Stopped
                } else {
                    Phase::Faulted
                }
            );
        }
    }
}

impl Drop for Counter {
    fn drop(&mut self) {
        self.fault(
            "input source stopped before count capture was sealed".into(),
            false,
        );
    }
}
