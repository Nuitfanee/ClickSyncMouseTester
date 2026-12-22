//! Source-side count observations; never a per-report timestamp or a session prefix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CountObservation {
    pub generation: u64,
    pub segment: u64,
    pub sequence: u64,
    pub ticks: u64,
    pub frequency: u64,
    pub started_ticks: u64,
    /// Cumulative completed pause spans in this capture generation.
    pub paused_ticks: u64,
    pub total: u64,
    pub motion: u64,
}

impl CountObservation {
    pub fn milliseconds(&self) -> f64 {
        self.ticks as f64 * 1000.0 / self.frequency as f64
    }
}
