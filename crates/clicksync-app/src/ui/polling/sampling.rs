use super::*;
use crate::product::polling_stream::Request;

impl GpuiHost {
    pub(in crate::ui) fn configure_polling_sampling(&mut self, status: &ControlView) {
        let runtime = self.runtime.borrow();
        if runtime.accepts_receiver(self.receiver)
            && let Some(source) = runtime.backend.as_ref().and_then(|b| b.polling_reader())
        {
            runtime.polling_stream.configure(Request {
                receiver: self.receiver.0,
                generation: status.generation,
                reset: self.domain_reset,
                mode: PollingMode::MotionReportRate,
                source,
                running: self.lock.locked() && status.phase == CapturePhase::Collecting,
                revision: self.polling.revision,
            });
        }
    }
}
