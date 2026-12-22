use super::*;
use crate::polling::Command;

impl WindowState {
    pub(super) fn post_control(&self) {
        let hwnd = self.capture.shared.raw_input_window.load(Ordering::Acquire);
        if unsafe { PostMessageW(hwnd as HWND, CONTROL_MESSAGE, 0, 0) } == 0 {
            self.shutdown.store(true, Ordering::Release);
        }
    }

    pub(super) fn prepare_count_boundary(&mut self, command: &InputCommand) -> io::Result<bool> {
        let InputCommand::Polling { command, ticket } = command else {
            unreachable!()
        };
        if self.capture.running || self.capture.counts.active() {
            return Err(io::Error::other(
                "stop active capture before switching its mode",
            ));
        }
        if !self.capture.shared.permit.allows(*ticket) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "polling permission expired",
            ));
        }
        let device = match command {
            Command::Start { device, .. } => *device,
            Command::Resume => self
                .capture
                .counts
                .selected()
                .ok_or_else(|| io::Error::other("no polling session"))?,
            _ => unreachable!(),
        };
        if !self
            .capture
            .device_states
            .iter()
            .any(|d| d.key == device && d.can_capture())
        {
            return Err(io::Error::other(
                "polling requires a connected eligible mouse",
            ));
        }
        self.capture.shared.motion.cancel_current();
        self.capture.observation = None;
        self.drain_buffer()
            .inspect_err(|error| self.count_read_failed(error))
    }

    pub(super) fn count_control(&mut self, command: Command, ticket: u64) -> io::Result<InputAck> {
        if matches!(command, Command::Start { .. } | Command::Resume) {
            self.capture.shared.motion.cancel_current();
            self.capture.observation = None;
        }
        let ticks = performance_ticks()?;
        let ack = self
            .capture
            .control_counts(&command, ticket, ticks, self.frequency)?;
        Ok(InputAck {
            generation: ack.generation,
            ticks,
            frequency: self.frequency,
            cutoff: 0,
        })
    }

    fn drain_buffer(&mut self) -> io::Result<bool> {
        let start = Instant::now();
        let mut buffer = self.buffer.take().expect("source owns one input buffer");
        let stopping = self.shutdown.clone();
        let result = drain_batches(
            || {
                let count = buffer.read()?;
                if count == 0 {
                    return Ok(false);
                }
                let ticks = performance_ticks()?;
                buffer.visit(count, |header, packet| {
                    self.route_raw(header, packet, ticks, header.wParam & 0xff)
                })?;
                Ok(true)
            },
            || budget_exhausted(start.elapsed(), stopping.load(Ordering::Acquire)),
        );
        self.buffer = Some(buffer);
        result
    }

    pub(super) fn handle_count_observation(&mut self) {
        if !self
            .capture
            .shared
            .polling
            .requested
            .load(Ordering::Acquire)
        {
            return;
        }
        if !self.capture.counts.active() {
            self.capture.shared.polling.cancel_request();
            return;
        }
        match self.drain_buffer() {
            Ok(true) => match performance_ticks() {
                Ok(ticks) => self.capture.counts.observe(ticks, self.frequency),
                Err(error) => self.count_read_failed(&error),
            },
            Ok(false) => {
                // Only the observation handler posts its own continuation. Ordinary
                // WM_INPUT drains never multiply these messages under sustained input.
                let hwnd = self.capture.shared.raw_input_window.load(Ordering::Acquire);
                if unsafe { PostMessageW(hwnd as HWND, COUNTS_MESSAGE, 0, 0) } == 0 {
                    self.count_read_failed(&io::Error::last_os_error());
                }
            }
            Err(error) => self.count_read_failed(&error),
        }
    }

    pub(super) fn drain_counts(&mut self) {
        if let Err(error) = self.drain_buffer() {
            self.count_read_failed(&error);
        }
    }

    pub(super) fn count_read_failed(&mut self, error: &io::Error) {
        self.capture.fault_counts(error.to_string(), false);
        self.capture.shared.polling.cancel_request();
    }
}

// true means a complete empty read; false keeps a partial observation pending.
fn drain_batches(
    mut batch: impl FnMut() -> io::Result<bool>,
    mut should_yield: impl FnMut() -> bool,
) -> io::Result<bool> {
    loop {
        if !batch()? {
            return Ok(true);
        }
        if should_yield() {
            return Ok(false);
        }
    }
}

fn budget_exhausted(elapsed: Duration, stopping: bool) -> bool {
    stopping || elapsed >= Duration::from_millis(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batch_budget_yields_at_one_ms_and_on_shutdown() {
        assert!(!budget_exhausted(Duration::from_micros(999), false));
        assert!(budget_exhausted(Duration::from_millis(1), false));
        assert!(budget_exhausted(Duration::ZERO, true));
    }
    #[test]
    fn multiple_buffers_yield_without_claiming_an_empty_observation() {
        let mut reads = 0;
        let complete = drain_batches(
            || {
                reads += 1;
                Ok(reads <= 3)
            },
            || false,
        )
        .unwrap();
        assert!(complete);
        assert_eq!(reads, 4);
        let mut reads = 0;
        let partial = drain_batches(
            || {
                reads += 1;
                Ok(true)
            },
            || true,
        )
        .unwrap();
        assert!(!partial);
        assert_eq!(reads, 1);
        assert!(drain_batches(|| Ok(false), || true).unwrap());
        assert!(drain_batches(|| Err(io::Error::other("read failed")), || false).is_err());
    }
}
