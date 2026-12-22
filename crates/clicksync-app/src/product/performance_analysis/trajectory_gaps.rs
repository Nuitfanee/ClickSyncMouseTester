use clicksync_chart::{ChartError, TimeBasis};
use clicksync_core::{SessionEvent, SessionSnapshot};

const NEIGHBORS: usize = 32;
const WINDOW: usize = 2 * NEIGHBORS + 1;
const STEP_RATIO: f64 = 3.0;
const COUNT_MARGIN: f64 = 2.0;

pub(crate) struct TrajectorySteps {
    pub selected: Vec<usize>,
    pub all_when_filtered: Option<Vec<usize>>,
}

/// A trajectory step belongs to a time selection when both reports of the
/// same segment fall inside its inclusive bounds on the chosen clock.
pub fn trajectory_step_in_range(
    snapshot: &SessionSnapshot,
    index: usize,
    basis: TimeBasis,
    range: Option<(f64, f64)>,
) -> bool {
    let Some(previous) = index.checked_sub(1).and_then(|i| snapshot.event_at(i)) else {
        return false;
    };
    let Some(current) = snapshot.event_at(index) else {
        return false;
    };
    previous.session_segment_id == current.session_segment_id
        && range.is_none_or(|(start, end)| {
            let frequency = snapshot.timestamp_frequency() as f64;
            [previous, current].iter().all(|event| {
                let ms = basis.ticks(*event) as f64 * 1000.0 / frequency;
                start <= ms && ms <= end
            })
        })
}

/// Report indices ending unusually long XY steps, in original report order.
/// A missing step breaks both the path and the local comparison window.
pub(crate) fn marked_trajectory_steps(
    snapshot: &SessionSnapshot,
    basis: TimeBasis,
    range: Option<(f64, f64)>,
    cancelled: &impl Fn() -> bool,
) -> Result<TrajectorySteps, ChartError> {
    let mut all = Vec::new();
    let mut selected = range.map(|_| Vec::new());
    let mut window = [None; WINDOW];
    let mut previous: Option<SessionEvent> = None;
    // Wait for the following neighbors. Padding lets the final steps use one-sided evidence.
    let reports = snapshot
        .events()
        .map(Some)
        .chain(std::iter::repeat_n(None, NEIGHBORS));
    for (index, report) in reports.enumerate() {
        if index.is_multiple_of(1024) && cancelled() {
            return Err(ChartError::Cancelled);
        }
        window[index % WINDOW] = previous
            .zip(report)
            .filter(|(a, b)| a.session_segment_id == b.session_segment_id)
            .map(|(a, b)| {
                let dx = a.session_cumulative_x.abs_diff(b.session_cumulative_x) as f64;
                let dy = a.session_cumulative_y.abs_diff(b.session_cumulative_y) as f64;
                (dx * dx + dy * dy).sqrt()
            });
        previous = report;
        if let Some(end_index) = index.checked_sub(NEIGHBORS)
            && is_spatial_gap(&window, end_index % WINDOW)
        {
            append_index(&mut all, end_index, snapshot.event_count())?;
            if let Some(selected) = &mut selected
                && trajectory_step_in_range(snapshot, end_index, basis, range)
            {
                append_index(selected, end_index, snapshot.event_count())?;
            }
        }
    }
    if cancelled() {
        return Err(ChartError::Cancelled);
    }
    if let Some(selected) = selected
        && selected.len() < all.len()
    {
        Ok(TrajectorySteps {
            selected,
            all_when_filtered: Some(all),
        })
    } else {
        Ok(TrajectorySteps {
            selected: all,
            all_when_filtered: None,
        })
    }
}

fn append_index(
    indices: &mut Vec<usize>,
    index: usize,
    report_count: usize,
) -> Result<(), ChartError> {
    if indices.len() == indices.capacity() {
        // Each index vector stays within the per-report reservation, even while
        // the full and cropped lists are both live during the spatial sort.
        let extra = indices.len().max(4).min(report_count - indices.len());
        indices
            .try_reserve_exact(extra)
            .map_err(|_| ChartError::AllocationFailed)?;
    }
    indices.push(index);
    Ok(())
}

fn is_spatial_gap(window: &[Option<f64>; WINDOW], center: usize) -> bool {
    let Some(step) = window[center] else {
        return false;
    };
    // A stationary neighborhood has a reference of zero, so the margin alone applies.
    if step < COUNT_MARGIN {
        return false;
    }
    let limit = (step - COUNT_MARGIN) / STEP_RATIO;
    let before = (1..=NEIGHBORS).map(|offset| window[(center + WINDOW - offset) % WINDOW]);
    let after = (1..=NEIGHBORS).map(|offset| window[(center + offset) % WINDOW]);
    let previous = ordinary_steps_fit(before, limit);
    if previous == Some(false) {
        return false;
    }
    ordinary_steps_fit(after, limit).or(previous).unwrap_or(false)
}

fn ordinary_steps_fit(neighbors: impl Iterator<Item = Option<f64>>, limit: f64) -> Option<bool> {
    let mut samples = 0;
    let mut moving = 0;
    let mut above_limit = 0;
    for length in neighbors.map_while(|step| step) {
        samples += 1;
        if length > 0.0 {
            moving += 1;
            above_limit += usize::from(length > limit);
            // Even a full side of moving reports cannot bring this fraction below the cutoff.
            if above_limit * 10 > NEIGHBORS {
                return Some(false);
            }
        }
    }
    // Nearest-rank P90 <= limit iff at least 90% of moving reports fit it.
    // Repeated positions count as observations but cannot lower the moving reference.
    (samples >= 3).then_some(above_limit * 10 <= moving)
}
