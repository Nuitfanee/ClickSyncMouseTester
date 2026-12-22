//! Original per-report output: timestamped records, motion arming, and SPSC admission.
use super::*;

impl CaptureState {
    pub(super) fn capture_record(
        &mut self,
        index: usize,
        mouse: RAWMOUSE,
        ticks: u64,
        capture_sequence: u64,
        timing_sequence: u64,
    ) {
        let key = self.device_states[index].key;
        let record = decode_mouse(mouse, ticks, capture_sequence, timing_sequence);
        let (delta_x, delta_y) = record.relative_delta();
        self.device_states[index].activity.observe(delta_x, delta_y);
        let mut selected_motion = None;
        if let Some(observation) = &self.observation {
            if observation.expire(&self.shared) {
                self.observation = None;
            } else if let Some(candidate) = observation.offer(&self.shared, key, &record) {
                let generation = observation.request.capture_generation;
                self.observation = None;
                if let Some(generation) = generation
                    && self.start(generation, &[key], true).is_err()
                {
                    self.shared
                        .motion
                        .publish(candidate.request, crate::observation::MotionResult::Revoked);
                    return;
                }
                if !self.shared.motion.publish(
                    candidate.request,
                    crate::observation::MotionResult::Selected(candidate),
                ) {
                    if generation.is_some() {
                        self.pause();
                    }
                    return;
                }
                selected_motion = Some(candidate);
            }
        }
        let active = self.is_active();
        let device = &self.device_states[index];
        if !active || !device.selected || !device.present {
            if let Some(candidate) = selected_motion {
                let _ = candidate;
                self.shared.wake.notify();
            }
            return;
        }
        self.session_sequence += 1;
        let captured = CapturedRecord {
            generation: self.generation,
            device_key: device.key,
            session_sequence: self.session_sequence,
            record,
        };
        match self.producer.push(captured) {
            Ok(()) => {
                self.shared.queued.fetch_add(1, Ordering::Relaxed);
                let depth = self.producer.buffer().capacity() - self.producer.slots();
                if depth > self.shared.high_watermark.load(Ordering::Relaxed) {
                    self.shared.high_watermark.store(depth, Ordering::Relaxed);
                }
                self.shared
                    .captured
                    .store(self.session_sequence, Ordering::Release);
                self.shared.wake.notify();
            }
            Err(_) => {
                self.shared
                    .captured
                    .store(self.session_sequence, Ordering::Relaxed);
                self.fail();
            }
        }
        if let Some(candidate) = selected_motion {
            let _ = candidate;
            self.shared.wake.notify();
        }
    }
}
