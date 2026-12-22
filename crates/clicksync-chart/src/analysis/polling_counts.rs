//! Bounded cumulative-count windows. No Windows, Session, or synthetic report times.
use super::polling::{HistoryPoint, PollingMetrics, RateStatus};
use clicksync_core::polling::CountObservation;
use std::collections::VecDeque;

const OBSERVATIONS: usize = 512;
const HISTORY: usize = 4096;
pub const MAX_AGE_MS: f64 = 50.0;

pub struct CountEngine {
    observations: VecDeque<CountObservation>,
    history: VecDeque<HistoryPoint>,
    latest: Option<CountObservation>,
    first_motion: Option<f64>,
    eligible: f64,
    pending_peak: Option<(f64, i32)>,
    metrics: PollingMetrics,
    segment: u64,
    logical_ms: f64,
    interrupted: bool,
}

impl Default for CountEngine {
    fn default() -> Self {
        Self {
            observations: VecDeque::with_capacity(OBSERVATIONS),
            history: VecDeque::with_capacity(HISTORY),
            latest: None,
            first_motion: None,
            eligible: 0.0,
            pending_peak: None,
            metrics: PollingMetrics::default(),
            segment: 0,
            logical_ms: 0.0,
            interrupted: false,
        }
    }
}

impl CountEngine {
    pub fn reset(&mut self) {
        self.observations.clear();
        self.history.clear();
        self.latest = None;
        self.first_motion = None;
        self.pending_peak = None;
        self.metrics = PollingMetrics::default();
        self.segment = 0;
        self.logical_ms = 0.0;
        self.interrupted = false;
    }

    pub fn unavailable(&mut self, status: RateStatus) {
        self.metrics.status = status;
        self.metrics.current_rate = None;
        self.metrics.empty_packet_percent = None;
        self.pending_peak = None;
        self.interrupted = true;
    }

    pub fn metrics(&self) -> &PollingMetrics {
        &self.metrics
    }
    pub fn history(&self) -> &VecDeque<HistoryPoint> {
        &self.history
    }
    pub fn logical_ms(&self) -> f64 {
        self.logical_ms
    }
    /// Actual endpoint counts used by the currently valid rate (for diagnostics).
    pub fn rate_window(&self) -> Option<(CountObservation, CountObservation)> {
        if self.metrics.status != RateStatus::Valid {
            return None;
        }
        let end = self.latest?;
        Some((self.before(end.milliseconds() - 300.0)?, end))
    }

    fn begin(&mut self, time: f64) {
        self.observations.clear();
        self.first_motion = None;
        self.pending_peak = None;
        self.eligible = time + 600.0;
        self.segment += 1;
        self.metrics.current_rate = None;
        self.metrics.empty_packet_percent = None;
        self.metrics.status = RateStatus::WarmingUp;
        self.interrupted = false;
    }

    fn before(&self, time: f64) -> Option<CountObservation> {
        let index = self
            .observations
            .partition_point(|p| p.milliseconds() <= time);
        index.checked_sub(1).map(|i| self.observations[i])
    }

    /// Returns true only for a new source observation. Reading cannot advance a peak.
    pub fn observe(&mut self, point: CountObservation) -> bool {
        if point.frequency == 0
            || point.motion > point.total
            || point.ticks < point.started_ticks
            || point.paused_ticks > point.ticks
        {
            self.unavailable(RateStatus::Incomplete);
            return false;
        }
        let mut previous = self.latest;
        if previous.is_some_and(|p| p.generation != point.generation) {
            self.reset();
            previous = None;
        }
        if previous.is_some_and(|p| point.sequence <= p.sequence) {
            return false;
        }
        let time = point.milliseconds();
        let new_segment = previous.is_none_or(|p| p.segment != point.segment);
        if let Some(p) = previous {
            if point.frequency != p.frequency
                || point.ticks < p.ticks
                || point.paused_ticks < p.paused_ticks
                || (!new_segment
                    && (point.paused_ticks != p.paused_ticks
                        || point.total < p.total
                        || point.motion < p.motion
                        || point.motion - p.motion > point.total - p.total))
            {
                self.unavailable(RateStatus::Incomplete);
                return false;
            }
        }
        let gap = !new_segment && previous.is_some_and(|p| time - p.milliseconds() > MAX_AGE_MS);
        if new_segment {
            let started = point.started_ticks as f64 * 1000.0 / point.frequency as f64;
            self.begin(started);
        } else if gap || self.interrupted {
            self.begin(time);
        }
        let new_motion = point.motion
            > previous
                .filter(|p| p.segment == point.segment)
                .map_or(0, |p| p.motion);
        // After a gap, accumulated input establishes a baseline, never a burst peak.
        if new_motion && !gap && self.first_motion.is_none() {
            self.first_motion = Some(time);
        }
        if self.observations.len() == OBSERVATIONS {
            self.observations.pop_front();
        }
        self.observations.push_back(point);
        while self.observations.len() > 2 && self.observations[1].milliseconds() <= time - 1000.0 {
            self.observations.pop_front();
        }
        self.latest = Some(point);
        self.logical_ms =
            (point.ticks - point.paused_ticks) as f64 * 1000.0 / point.frequency as f64;
        if gap {
            self.metrics.status = RateStatus::Delayed;
            return true;
        }
        let was_out_of_range = self.metrics.status == RateStatus::OutOfRange;
        self.metrics.status = RateStatus::WarmingUp;
        self.metrics.current_rate = None;
        self.metrics.empty_packet_percent = None;
        let ready = self.first_motion.is_some_and(|first| time - first >= 310.0);
        let Some(start) = self.before(time - 300.0).filter(|_| ready) else {
            return true;
        };
        let rate = (point.motion - start.motion) as f64 * point.frequency as f64
            / (point.ticks - start.ticks) as f64;
        if rate > 20000.0 {
            if !was_out_of_range {
                self.segment += 1;
            }
            self.metrics.status = RateStatus::OutOfRange;
            self.metrics.current_rate = None;
            self.metrics.empty_packet_percent = None;
            self.pending_peak = None;
            return true;
        }
        self.metrics.status = RateStatus::Valid;
        self.metrics.current_rate = Some(rate.round_ties_even() as i32);
        self.metrics.empty_packet_percent = self
            .before(time - 1000.0)
            .filter(|_| {
                self.first_motion
                    .is_some_and(|first| time - first >= 1000.0)
            })
            .and_then(|start| {
                let total = point.total - start.total;
                (total > 0)
                    .then(|| (total - (point.motion - start.motion)) as f64 * 100.0 / total as f64)
            });
        if new_motion && time >= self.eligible {
            self.advance_peak(time, rate);
        }
        if !new_motion {
            self.pending_peak = None;
        }
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(HistoryPoint {
            logical_ms: self.logical_ms,
            observed_ms: time,
            rate,
            segment: self.segment,
        });
        while self
            .history
            .front()
            .is_some_and(|p| p.logical_ms < self.logical_ms - 3000.0)
        {
            self.history.pop_front();
        }
        true
    }

    fn advance_peak(&mut self, time: f64, rate: f64) {
        let nearest = [125, 250, 500, 1000, 2000, 4000, 8000]
            .into_iter()
            .min_by(|a, b| {
                ((rate - *a as f64).abs() / *a as f64)
                    .total_cmp(&((rate - *b as f64).abs() / *b as f64))
            })
            .unwrap();
        let candidate = if (rate - nearest as f64).abs() / nearest as f64 <= 0.015 {
            nearest
        } else {
            rate.round_ties_even() as i32
        };
        if candidate <= self.metrics.peak_rate {
            self.pending_peak = None;
            return;
        }
        match self.pending_peak {
            Some((started, minimum)) if time - started >= 20.0 => {
                self.metrics.peak_rate = minimum.min(candidate);
                self.pending_peak = None;
            }
            Some((started, minimum)) => self.pending_peak = Some((started, minimum.min(candidate))),
            None => self.pending_peak = Some((time, candidate)),
        }
    }
}
