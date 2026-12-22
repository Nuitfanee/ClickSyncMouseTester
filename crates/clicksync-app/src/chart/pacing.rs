//! Preview admission only: capture and pointer/viewport updates never use this gate.
use std::time::{Duration, Instant};

const RATES: [u32; 4] = [crate::preview_cadence::DEFAULT_HZ, 30, 15, 5];

#[derive(Default)]
pub(crate) struct PreviewPacing {
    level: usize,
    next: Option<Instant>,
    pressure_since: Option<Instant>,
    healthy_since: Option<Instant>,
}

impl PreviewPacing {
    pub fn admit(&mut self, now: Instant, capturing: bool, backlog: u64, available: usize) -> bool {
        if !capturing {
            *self = Self::default();
            return true;
        }
        let pressured = backlog >= 512 || available < 256 * 1024 * 1024;
        if pressured {
            self.healthy_since = None;
            let since = self.pressure_since.get_or_insert(now);
            if now.saturating_duration_since(*since) >= Duration::from_millis(100) {
                self.level = (self.level + 1).min(RATES.len() - 1);
                *since = now;
            }
        } else {
            self.pressure_since = None;
            let since = self.healthy_since.get_or_insert(now);
            if now.saturating_duration_since(*since) >= Duration::from_secs(1) {
                self.level = self.level.saturating_sub(1);
                *since = now;
            }
        }
        if self.next.is_some_and(|next| now < next) {
            return false;
        }
        let period = Duration::from_nanos(1_000_000_000u64.div_ceil(u64::from(RATES[self.level])));
        // Keep the previous deadline across small delays; never backfill a stall.
        self.next = Some(crate::preview_cadence::advance(self.next, now, period));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn healthy_daily_preview_uses_60hz_and_pressure_recovers_without_backfill() {
        let mut p = PreviewPacing::default();
        let t = Instant::now();
        assert!(p.admit(t, true, 0, usize::MAX));
        assert!(!p.admit(t + Duration::from_millis(9), true, 0, usize::MAX));
        assert!(!p.admit(t + Duration::from_millis(16), true, 0, usize::MAX));
        assert!(p.admit(t + Duration::from_millis(17), true, 0, usize::MAX));
        p.admit(t + Duration::from_millis(20), true, 600, usize::MAX);
        p.admit(t + Duration::from_millis(120), true, 600, usize::MAX);
        assert_eq!(p.level, 1);
        p.admit(t + Duration::from_millis(200), true, 0, usize::MAX);
        p.admit(t + Duration::from_millis(1201), true, 0, usize::MAX);
        assert_eq!(p.level, 0);
        assert!(p.admit(t + Duration::from_millis(1202), false, 0, 0));
    }

    #[test]
    fn preview_deadlines_skip_stalls_and_keep_display_jitter_from_accumulating() {
        let mut p = PreviewPacing::default();
        let t = Instant::now();
        assert!(p.admit(t, true, 0, usize::MAX));
        assert!(p.admit(t + Duration::from_millis(18), true, 0, usize::MAX));
        assert!(p.admit(t + Duration::from_millis(34), true, 0, usize::MAX));
        assert!(p.admit(t + Duration::from_secs(2), true, 0, usize::MAX));
        assert!(!p.admit(t + Duration::from_millis(2001), true, 0, usize::MAX));
        assert!(p.admit(t + Duration::from_millis(2017), true, 0, usize::MAX));
    }

    #[test]
    fn memory_pressure_reaches_five_hz_and_recovers_only_to_sixty() {
        let mut p = PreviewPacing::default();
        let t = Instant::now();
        for ms in [0, 100, 200, 300, 400] {
            p.admit(t + Duration::from_millis(ms), true, 0, 0);
        }
        assert_eq!(RATES[p.level], 5);
        for ms in [500, 1500, 2500, 3500, 4500] {
            p.admit(t + Duration::from_millis(ms), true, 0, usize::MAX);
        }
        assert_eq!(RATES[p.level], crate::preview_cadence::DEFAULT_HZ);
    }
}
