//! Shared automatic-prefix and live-preview cadence; never gates input capture.
use std::time::{Duration, Instant};

pub(crate) const DEFAULT_HZ: u32 = 60;
pub(crate) const DEFAULT_PERIOD: Duration =
    Duration::from_nanos(1_000_000_000u64.div_ceil(DEFAULT_HZ as u64));

pub(crate) fn advance(next: Option<Instant>, now: Instant, period: Duration) -> Instant {
    next.map(|deadline| deadline + period)
        .filter(|deadline| *deadline > now)
        .unwrap_or(now + period)
}
