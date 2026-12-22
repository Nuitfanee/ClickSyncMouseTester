//! Local count control. The record owner's acknowledgements never represent count capture.
use super::*;
use clicksync_capture::polling::{Ack, Command, Phase, Reader};
use clicksync_core::protocol::CaptureSource;

#[derive(Clone, Debug, serde::Serialize)]
pub struct ControlView {
    pub phase: CapturePhase,
    pub generation: u64,
    pub selected_device_keys: Vec<u32>,
    pub complete: bool,
    pub command_pending: bool,
    pub capture_fault: Option<CaptureFault>,
    pub error: Option<String>,
}

impl ControlView {
    pub fn incomplete(&self) -> bool {
        !self.complete || self.phase == CapturePhase::Faulted
    }
}
impl From<&AppStatus> for ControlView {
    fn from(s: &AppStatus) -> Self {
        Self {
            phase: s.phase,
            generation: s.generation,
            selected_device_keys: s.selected_device_keys.clone(),
            command_pending: s.command_pending,
            complete: s.complete && s.overflow == 0 && s.ignored_after_limit == 0,
            capture_fault: s.capture_fault,
            error: s.error.clone(),
        }
    }
}

impl Backend {
    pub fn polling_reader(&self) -> Option<Reader> {
        self.local_shared.as_ref().map(|s| Reader::new(s.clone()))
    }
    pub fn control_view(&self) -> ControlView {
        self.control_view_from(&self.state.lock().expect("application status lock"))
    }
    pub fn control_view_from(&self, state: &AppStatus) -> ControlView {
        let mut view = ControlView::from(state);
        if let Some(s) = self.local_shared.as_ref().and_then(|s| s.polling.status()) {
            view.generation = s.generation;
            view.selected_device_keys = vec![s.device];
            view.phase = match s.phase {
                Phase::Collecting => CapturePhase::Collecting,
                Phase::Paused => CapturePhase::Paused,
                Phase::Stopped => CapturePhase::Stopped,
                Phase::Faulted => CapturePhase::Faulted,
            };
            view.complete = s.error.is_none();
            view.capture_fault = s.error.as_ref().map(|_| {
                if s.disconnected {
                    CaptureFault::DeviceDisconnected
                } else {
                    CaptureFault::Incomplete
                }
            });
            view.error = s.error;
        }
        view
    }
    pub fn enqueue_polling(
        &self,
        command: Command,
    ) -> Result<mpsc::Receiver<Result<Ack, String>>, String> {
        if self.local_shared.is_none() {
            return Err("count capture requires in-process input".into());
        }
        let (reply, receiver) = mpsc::sync_channel(1);
        self.requests
            .try_send(DriverRequest::Polling {
                command,
                permit: self.capture_ticket(),
                reply,
            })
            .map_err(|e| format!("control queue unavailable: {e}"))?;
        Ok(receiver)
    }
}

pub(super) fn drive(
    transport: &mut ControlTransport,
    command: Command,
    permit: u64,
    ingestion: &mpsc::SyncSender<IngestMessage>,
    state: &Arc<Mutex<AppStatus>>,
) -> Result<Ack, String> {
    let ControlTransport::Local(runtime) = transport else {
        return Err("count capture requires in-process input".into());
    };
    runtime
        .validate_polling_command(&command, permit)
        .map_err(|e| e.to_string())?;
    if matches!(command, Command::Start { .. }) && runtime.shared().polling.status().is_some() {
        runtime
            .polling_command(Command::Stop, 0)
            .map_err(|e| e.to_string())?;
    }
    if matches!(command, Command::Start { .. }) && runtime.shared().polling.status().is_none() {
        // Seal and consume the old recorded prefix before changing the source output.
        let ack = runtime
            .command(ControlCommand::Stop, 0)
            .map_err(|e| e.to_string())?;
        if let Some(error) = ack.error.clone() {
            return Err(error);
        }
        ingestion
            .send(IngestMessage::Ack(ack.clone()))
            .map_err(|e| e.to_string())?;
        runtime.shared().wake.notify();
        let deadline = Instant::now() + IO_TIMEOUT;
        loop {
            let (reply, drained) = mpsc::sync_channel(1);
            ingestion
                .send(IngestMessage::Drained {
                    generation: ack.generation,
                    queued: ack.queued,
                    reply,
                })
                .map_err(|e| e.to_string())?;
            runtime.shared().wake.notify();
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or("record capture did not drain before count capture")?;
            if drained.recv_timeout(remaining).map_err(|e| e.to_string())? {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
    let result = runtime
        .polling_command(command.clone(), permit)
        .map_err(|e| e.to_string())?;
    if let Command::Reset { generation } = command {
        // A real record reset advances its own identity; no synthetic count ACK is ingested.
        let ack = runtime
            .command(ControlCommand::Reset { generation }, 0)
            .map_err(|e| e.to_string())?;
        if let Some(error) = ack.error.clone() {
            return Err(error);
        }
        ingestion
            .send(IngestMessage::Reset(ack))
            .map_err(|e| e.to_string())?;
        runtime.shared().wake.notify();
        let deadline = Instant::now() + IO_TIMEOUT;
        while state.lock().unwrap().generation != generation {
            if Instant::now() >= deadline {
                return Err("record owner did not acknowledge mode reset".into());
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
    Ok(result)
}

/// UI acknowledgements preserve the two source contracts; no synthetic queue watermarks.
#[derive(Clone, Debug)]
pub enum ControlAck {
    Record(CaptureAck),
    Counts(Ack),
}
impl ControlAck {
    pub fn generation(&self) -> u64 {
        match self {
            Self::Record(a) => a.generation,
            Self::Counts(a) => a.generation,
        }
    }
}

pub(super) enum Reply {
    Record(mpsc::SyncSender<Result<CaptureAck, String>>),
    Ui(mpsc::SyncSender<Result<ControlAck, String>>),
}
impl Reply {
    pub fn send(self, result: Result<CaptureAck, String>) {
        match self {
            Self::Record(sender) => {
                let _ = sender.send(result);
            }
            Self::Ui(sender) => {
                let _ = sender.send(result.map(ControlAck::Record));
            }
        }
    }
}

pub enum UiCommand {
    Capture(ControlCommand),
    StartPolling {
        generation: u64,
        device: u32,
        source: CaptureSource,
    },
}
impl Backend {
    pub fn enqueue_ui(
        &self,
        command: UiCommand,
    ) -> Result<mpsc::Receiver<Result<ControlAck, String>>, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.requests
            .try_send(DriverRequest::Ui {
                command,
                permit: self.capture_ticket(),
                reply,
            })
            .map_err(|e| format!("control queue unavailable: {e}"))?;
        Ok(receiver)
    }
}

pub(super) fn count_command(command: &ControlCommand) -> Option<Command> {
    match command {
        ControlCommand::Pause => Some(Command::Pause),
        ControlCommand::Resume => Some(Command::Resume),
        ControlCommand::Stop => Some(Command::Stop),
        ControlCommand::Reset { generation } => Some(Command::Reset {
            generation: *generation,
        }),
        _ => None,
    }
}

/// Retire a count session before record activation; legacy callers receive only real record ACKs.
pub(super) fn before_record(
    transport: &mut ControlTransport,
    command: &ControlCommand,
    permit: u64,
) -> Result<(), String> {
    let ControlTransport::Local(runtime) = transport else {
        return Ok(());
    };
    if runtime.shared().polling.status().is_none() {
        return Ok(());
    }
    let boundary = match command {
        ControlCommand::Start { generation, .. } => {
            runtime
                .validate_record_mode_start(command)
                .map_err(|e| e.to_string())?;
            if !runtime.shared().permit.allows(permit) {
                return Err("capture permission expired before mode switch".into());
            }
            Some(Command::Reset {
                generation: *generation,
            })
        }
        ControlCommand::Resume => return Err("record resume cannot resume a count session".into()),
        ControlCommand::Shutdown => Some(Command::Stop),
        other => count_command(other),
    };
    if let Some(boundary) = boundary {
        runtime
            .validate_polling_command(&boundary, permit)
            .map_err(|e| e.to_string())?;
        if matches!(boundary, Command::Reset { .. }) {
            runtime
                .polling_command(Command::Stop, 0)
                .map_err(|e| e.to_string())?;
        }
        runtime
            .polling_command(boundary, permit)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ui(backend: &Backend, command: UiCommand) -> ControlAck {
        backend
            .enqueue_ui(command)
            .unwrap()
            .recv_timeout(IO_TIMEOUT)
            .unwrap()
            .unwrap()
    }
    fn start(generation: u64) -> UiCommand {
        UiCommand::StartPolling {
            generation,
            device: 1,
            source: CaptureSource::Replay {
                records_per_device: 8000,
                reports_per_second: 8000,
                real_time: false,
            },
        }
    }
    fn observation(backend: &Backend) -> clicksync_capture::polling::Observation {
        let reader = backend.polling_reader().unwrap();
        let deadline = Instant::now() + IO_TIMEOUT;
        loop {
            if let Some(p) = reader.latest()
                && p.count.total == 8000
            {
                return p;
            }
            assert!(Instant::now() < deadline, "count observation deadline");
            thread::sleep(Duration::from_millis(1));
        }
    }
    #[test]
    fn polling_mode_bypasses_session_and_supports_pause_reset_and_record_switch() {
        let mut backend = Backend::spawn_in_process(true).unwrap();
        backend.set_capture_permitted(true);
        assert!(matches!(ui(&backend, start(1)), ControlAck::Counts(_)));
        let p = observation(&backend);
        let rejected = backend
            .enqueue_ui(UiCommand::Capture(ControlCommand::Start {
                generation: 2,
                device_keys: vec![99],
                start_fresh: true,
                source: CaptureSource::Replay {
                    records_per_device: 10,
                    reports_per_second: 1000,
                    real_time: false,
                },
            }))
            .unwrap()
            .recv_timeout(IO_TIMEOUT)
            .unwrap();
        assert!(rejected.is_err());
        assert_eq!(backend.control_view().generation, 1);
        assert_eq!(backend.control_view().phase, CapturePhase::Collecting);
        let expected = (0..8000).filter(|i| i % 7 != 3 || i % 5 != 2).count();
        assert_eq!(p.count.motion, expected as u64);
        assert_eq!(backend.state().received_records, 0);
        assert!(backend.latest_snapshot().is_none());
        let (reply, recv) = mpsc::sync_channel(1);
        backend
            .ingestion
            .send(IngestMessage::Inspect(Box::new(move |owner, batch| {
                reply.send((owner.sessions.len(), batch.len())).unwrap();
            })))
            .unwrap();
        backend.wake_owner();
        assert_eq!(recv.recv_timeout(IO_TIMEOUT).unwrap(), (0, 0));
        backend.set_capture_permitted(false);
        ui(&backend, UiCommand::Capture(ControlCommand::Pause));
        assert_eq!(backend.control_view().phase, CapturePhase::Paused);
        backend.set_capture_permitted(true);
        ui(&backend, UiCommand::Capture(ControlCommand::Resume));
        assert_eq!(
            backend.polling_reader().unwrap().status().unwrap().segment,
            2
        );
        backend.set_capture_permitted(false);
        ui(
            &backend,
            UiCommand::Capture(ControlCommand::Reset { generation: 2 }),
        );
        assert!(backend.polling_reader().unwrap().status().is_none());
        assert_eq!(backend.control_view().generation, 2);
        backend.set_capture_permitted(true);
        ui(
            &backend,
            UiCommand::Capture(ControlCommand::Start {
                generation: 3,
                device_keys: vec![1],
                start_fresh: true,
                source: CaptureSource::Replay {
                    records_per_device: 6,
                    reports_per_second: 1000,
                    real_time: false,
                },
            }),
        );
        let deadline = Instant::now() + IO_TIMEOUT;
        while backend.state().received_records < 6 {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        backend.set_capture_permitted(false);
        ui(&backend, UiCommand::Capture(ControlCommand::Stop));
        backend.set_capture_permitted(true);
        ui(&backend, start(4));
        observation(&backend);
        assert_eq!(backend.state().received_records, 6);
        assert_eq!(backend.control_view().generation, 4);
        // A delayed fault-stop from the retired record owner cannot stop counting.
        backend
            .requests
            .send(DriverRequest::FaultStop { generation: 3 })
            .unwrap();
        ui(&backend, UiCommand::Capture(ControlCommand::Discover));
        assert_eq!(backend.control_view().phase, CapturePhase::Collecting);
        backend.shutdown().unwrap();
    }
    #[test]
    fn polling_rejects_revoked_start_and_late_resume_without_reactivation() {
        let mut backend = Backend::spawn_in_process(true).unwrap();
        backend.set_capture_permitted(false);
        assert!(
            backend
                .enqueue_ui(start(1))
                .unwrap()
                .recv_timeout(IO_TIMEOUT)
                .unwrap()
                .is_err()
        );
        assert!(backend.polling_reader().unwrap().status().is_none());
        backend.set_capture_permitted(true);
        ui(&backend, start(2));
        backend.set_capture_permitted(false);
        backend.enqueue(ControlCommand::Pause).unwrap();
        // Same serial driver guarantees that pause is applied before this resume.
        assert!(
            backend
                .enqueue_ui(UiCommand::Capture(ControlCommand::Resume))
                .unwrap()
                .recv_timeout(IO_TIMEOUT)
                .unwrap()
                .is_err()
        );
        assert_eq!(backend.control_view().phase, CapturePhase::Paused);
        backend.shutdown().unwrap();
    }
    #[test]
    fn real_time_polling_recovers_after_pause_and_certifies_silence() {
        let mut backend = Backend::spawn_in_process(true).unwrap();
        backend.set_capture_permitted(true);
        ui(
            &backend,
            UiCommand::StartPolling {
                generation: 1,
                device: 1,
                source: CaptureSource::Replay {
                    records_per_device: 100,
                    reports_per_second: 1000,
                    real_time: true,
                },
            },
        );
        let reader = backend.polling_reader().unwrap();
        let mut latest = None;
        let until = Instant::now() + Duration::from_millis(40);
        while Instant::now() < until {
            latest = reader.latest().or(latest);
            thread::sleep(Duration::from_millis(2));
        }
        let first = latest.unwrap();
        backend.set_capture_permitted(false);
        ui(&backend, UiCommand::Capture(ControlCommand::Pause));
        let paused = reader.status().unwrap();
        thread::sleep(Duration::from_millis(60));
        backend.set_capture_permitted(true);
        let ack = ui(&backend, UiCommand::Capture(ControlCommand::Resume));
        let ControlAck::Counts(ack) = ack else {
            panic!("count ack")
        };
        assert!(ack.ticks > paused.ticks);
        let deadline = Instant::now() + Duration::from_secs(2);
        let resumed = loop {
            if let Some(p) = reader.latest()
                && p.count.segment == 2
            {
                break p;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(resumed.count.started_ticks, ack.ticks);
        assert!(resumed.count.ticks >= ack.ticks);
        assert!(resumed.count.sequence > first.count.sequence);
        thread::sleep(Duration::from_millis(180));
        let mut last = resumed;
        let until = Instant::now() + Duration::from_millis(40);
        while Instant::now() < until {
            last = reader.latest().unwrap_or(last);
            thread::sleep(Duration::from_millis(2));
        }
        let frozen = last;
        thread::sleep(Duration::from_millis(30));
        let until = Instant::now() + Duration::from_millis(20);
        while Instant::now() < until {
            last = reader.latest().unwrap_or(last);
            thread::sleep(Duration::from_millis(2));
        }
        assert!(last.count.ticks > frozen.count.ticks);
        assert_eq!(last.count.total, frozen.count.total);
        assert_eq!(backend.state().received_records, 0);
        backend.shutdown().unwrap();
    }
    #[test]
    fn rejected_count_start_leaves_existing_record_capture_running() {
        let mut backend = Backend::spawn_in_process(true).unwrap();
        backend.set_capture_permitted(true);
        ui(
            &backend,
            UiCommand::Capture(ControlCommand::Start {
                generation: 1,
                device_keys: vec![1],
                start_fresh: true,
                source: CaptureSource::Replay {
                    records_per_device: 100_000,
                    reports_per_second: 1000,
                    real_time: true,
                },
            }),
        );
        let result = backend
            .enqueue_ui(UiCommand::StartPolling {
                generation: 2,
                device: 99,
                source: CaptureSource::Replay {
                    records_per_device: 1000,
                    reports_per_second: 1000,
                    real_time: true,
                },
            })
            .unwrap()
            .recv_timeout(IO_TIMEOUT)
            .unwrap();
        assert!(result.is_err());
        assert!(backend.local_shared.as_ref().unwrap().is_active());
        assert!(backend.polling_reader().unwrap().status().is_none());
        backend.shutdown().unwrap();
    }

    #[test]
    fn rejected_legacy_reset_cannot_stop_the_active_count_session() {
        let mut backend = Backend::spawn_in_process(true).unwrap();
        backend.set_capture_permitted(true);
        ui(&backend, start(1));
        let result = backend
            .enqueue_tracked(ControlCommand::Reset { generation: 1 })
            .unwrap()
            .recv_timeout(IO_TIMEOUT)
            .unwrap();
        assert!(result.is_err());
        assert_eq!(backend.control_view().phase, CapturePhase::Collecting);
        assert_eq!(backend.control_view().generation, 1);
        backend.shutdown().unwrap();
    }
}
