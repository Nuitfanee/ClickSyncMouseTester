//! Time-interval statistics and spatial trajectory marks for a fixed recording.

use crate::product::performance_analysis::MarkedGap;
mod spatial;
pub(crate) use spatial::Endpoint;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GapStatistics {
    pub count: usize,
    pub mean_ms: Option<f64>,
}

#[derive(Default)]
pub struct GapIndex {
    starts: Vec<Gap>,
    ends: Vec<(f64, f64)>,
    pub(crate) trajectory: spatial::SpatialIndex,
    all_trajectory_when_filtered: Option<Vec<usize>>,
    _reservation: Option<clicksync_core::BudgetReservation>,
}

#[derive(Clone, Copy)]
struct Gap {
    bounds: [f64; 2],
    duration_sum: f64,
    max_end: f64,
}

impl GapIndex {
    #[cfg(test)]
    pub(super) fn new(
        gaps: Vec<[f64; 2]>,
        reservation: Option<clicksync_core::BudgetReservation>,
    ) -> Self {
        let marked = gaps.into_iter().enumerate()
            .map(|(source_index, bounds)| MarkedGap { bounds, source_index }).collect();
        Self::try_time(marked, reservation, &|| false).unwrap()
    }

    pub(super) fn try_time(
        gaps: Vec<MarkedGap>,
        mut reservation: Option<clicksync_core::BudgetReservation>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        let check = || if cancelled() { Err("gap index cancelled".to_owned()) } else { Ok(()) };
        check()?;
        // Do not inherit the full temporary interval vector's spare capacity
        // after filtering it down to a handful of actual gaps.
        let mut starts = Vec::new();
        starts.try_reserve_exact(gaps.len()).map_err(|e| e.to_string())?;
        for chunk in gaps.chunks(1024) {
            starts.extend(chunk.iter().map(|gap| Gap {
                bounds: gap.bounds,
                duration_sum: gap.bounds[1] - gap.bounds[0],
                max_end: gap.bounds[1],
            }));
            check()?;
        }
        drop(gaps);
        // Preserve equal-key ordering and therefore floating prefix sums from
        // the existing index. These in-place sorts need no merge allocation.
        check()?;
        starts.sort_unstable_by(|a, b| a.bounds[0].total_cmp(&b.bounds[0]));
        check()?;
        let mut ends = Vec::new();
        ends.try_reserve_exact(starts.len()).map_err(|e| e.to_string())?;
        for chunk in starts.chunks(1024) {
            ends.extend(chunk.iter().map(|gap| (gap.bounds[1], gap.duration_sum)));
            check()?;
        }
        check()?;
        ends.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        check()?;
        let mut total = 0.0;
        for chunk in starts.chunks_mut(1024) {
            for gap in chunk {
                total += gap.duration_sum;
                gap.duration_sum = total;
            }
            check()?;
        }
        total = 0.0;
        for chunk in ends.chunks_mut(1024) {
            for (_, sum) in chunk {
                total += *sum;
                *sum = total;
            }
            check()?;
        }
        index_max_end(&mut starts, cancelled)?;
        check()?;
        if let Some(lease) = &mut reservation {
            let retained = starts.capacity() * std::mem::size_of::<Gap>()
                + ends.capacity() * std::mem::size_of::<(f64, f64)>();
            // Temporary interval/median buffers are gone; the index owns only
            // its actual retained vectors, even if no gaps were found.
            lease.shrink_to(retained);
        }
        Ok(Self {
            starts,
            ends,
            _reservation: reservation,
            ..Self::default()
        })
    }

    pub(super) fn try_trajectory(
        snapshot: &clicksync_core::SessionSnapshot,
        basis: clicksync_chart::TimeBasis,
        range: Option<(f64, f64)>,
        mut reservation: Option<clicksync_core::BudgetReservation>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        let steps = crate::product::performance_analysis::marked_trajectory_steps(
            snapshot, basis, range, cancelled,
        ).map_err(|error| error.to_string())?;
        let trajectory = spatial::SpatialIndex::build(steps.selected, snapshot, cancelled)?;
        if let Some(lease) = &mut reservation {
            let full_bytes = steps.all_when_filtered.as_ref().map_or(0, |v| v.capacity() * size_of::<usize>());
            lease.shrink_to(trajectory.retained_bytes() + full_bytes);
        }
        Ok(Self { trajectory, all_trajectory_when_filtered: steps.all_when_filtered,
            _reservation: reservation, ..Self::default() })
    }

    /// Original report indices ending marked trajectory segments, in ascending order.
    pub fn trajectory_source_indices(&self) -> &[usize] {
        self.trajectory.source_indices()
    }

    /// All candidates in the same recording, including steps outside this plot's time selection.
    pub fn trajectory_all_source_indices(&self) -> &[usize] {
        self.all_trajectory_when_filtered.as_deref().unwrap_or_else(|| self.trajectory_source_indices())
    }

    /// Count positive-width intersections, using each marked gap's full duration.
    /// Endpoints are indexed independently: raw timestamps can be out of order.
    pub fn query(&self, start_ms: f64, end_ms: f64) -> GapStatistics {
        if !start_ms.is_finite() || !end_ms.is_finite() || end_ms <= start_ms {
            return GapStatistics::default();
        }
        let started = self.starts.partition_point(|gap| gap.bounds[0] < end_ms);
        let ended = self.ends.partition_point(|&(time, _)| time <= start_ms);
        let count = started - ended;
        let started_sum = started
            .checked_sub(1)
            .map_or(0.0, |index| self.starts[index].duration_sum);
        let ended_sum = ended.checked_sub(1).map_or(0.0, |index| self.ends[index].1);
        GapStatistics {
            count,
            mean_ms: (count > 0).then(|| (started_sum - ended_sum) / count as f64),
        }
    }

    /// Visit only overlapping marks in start order; return node visits for workload checks.
    pub fn for_each_visible(
        &self,
        start_ms: f64,
        end_ms: f64,
        mut visit: impl FnMut([f64; 2]),
    ) -> usize {
        if !start_ms.is_finite() || !end_ms.is_finite() || end_ms <= start_ms {
            return 0;
        }
        visit_visible(&self.starts, start_ms, end_ms, &mut visit)
    }
}

// Midpoints form a balanced implicit tree, with no per-node allocation.
fn index_max_end(gaps: &mut [Gap], cancelled: &impl Fn() -> bool) -> Result<f64, String> {
    if gaps.is_empty() {
        return Ok(f64::NEG_INFINITY);
    }
    // A small subtree is one useful work unit. Do not poll at every node or
    // empty child; large trees return to a checkpoint after each leaf subtree.
    if gaps.len() <= 1024 {
        let maximum = index_subtree(gaps);
        return if cancelled() { Err("gap index cancelled".into()) } else { Ok(maximum) };
    }
    let middle = gaps.len() / 2;
    let (left, rest) = gaps.split_at_mut(middle);
    let (gap, right) = rest.split_first_mut().unwrap();
    gap.max_end = gap.bounds[1]
        .max(index_max_end(left, cancelled)?)
        .max(index_max_end(right, cancelled)?);
    Ok(gap.max_end)
}

fn index_subtree(gaps: &mut [Gap]) -> f64 {
    if gaps.is_empty() { return f64::NEG_INFINITY; }
    let middle = gaps.len() / 2;
    let (left, rest) = gaps.split_at_mut(middle);
    let (gap, right) = rest.split_first_mut().unwrap();
    gap.max_end = gap.bounds[1].max(index_subtree(left)).max(index_subtree(right));
    gap.max_end
}

fn visit_visible(
    gaps: &[Gap],
    start_ms: f64,
    end_ms: f64,
    visit: &mut impl FnMut([f64; 2]),
) -> usize {
    if gaps.is_empty() {
        return 0;
    }
    let middle = gaps.len() / 2;
    let gap = &gaps[middle];
    if gaps[0].bounds[0] >= end_ms || gap.max_end <= start_ms {
        return 1;
    }
    let left = visit_visible(&gaps[..middle], start_ms, end_ms, visit);
    if gap.bounds[0] < end_ms && gap.bounds[1] > start_ms {
        visit(gap.bounds);
    }
    1 + left + visit_visible(&gaps[middle + 1..], start_ms, end_ms, visit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_checks_completed_subtrees_not_nodes_or_empty_children() {
        let mut gaps: Vec<_> = (0..8193).map(|i| Gap {
            bounds: [i as f64, i as f64 + 2.0],
            duration_sum: 2.0,
            max_end: f64::NAN,
        }).collect();
        let checks = std::cell::Cell::new(0);
        assert_eq!(index_max_end(&mut gaps, &|| {
            checks.set(checks.get() + 1);
            false
        }).unwrap(), 8194.0);
        assert_eq!(checks.get(), 8, "check once per bounded subtree, not per node");
        fn verify(gaps: &[Gap]) -> f64 {
            if gaps.is_empty() { return f64::NEG_INFINITY; }
            let mid = gaps.len() / 2;
            let expected = gaps[mid].bounds[1]
                .max(verify(&gaps[..mid])).max(verify(&gaps[mid + 1..]));
            assert_eq!(gaps[mid].max_end, expected);
            expected
        }
        verify(&gaps);
        for gap in &mut gaps { gap.max_end = f64::NAN; }
        assert!(index_max_end(&mut gaps, &|| true).is_err());
        assert_eq!(gaps.iter().filter(|gap| gap.max_end.is_finite()).count(), 1024);
    }

    #[test]
    fn cancelled_index_build_releases_its_reservation() {
        let budget = clicksync_core::SharedByteBudget::new(1024 * 1024);
        let gaps = (0..8192).map(|i| MarkedGap {
            bounds: [i as f64, i as f64 + 2.0], source_index: i,
        }).collect();
        let calls = std::cell::Cell::new(0);
        let result = GapIndex::try_time(gaps, Some(budget.try_reserve(8192 * 64).unwrap()), &|| {
            calls.set(calls.get() + 1);
            calls.get() > 12
        });
        assert!(result.is_err());
        assert_eq!(budget.reserved_bytes(), 0);
    }

    #[test]
    fn sparse_gap_results_release_whole_history_scratch() {
        let budget = clicksync_core::SharedByteBudget::new(1024 * 1024);
        let index = GapIndex::new(vec![[1.0, 5.0]], Some(budget.try_reserve(640_000).unwrap()));
        assert_eq!(budget.reserved_bytes(), std::mem::size_of::<Gap>() + 16);
        assert_eq!(index.query(2.0, 3.0).count, 1);
        drop(index);
        assert_eq!(budget.reserved_bytes(), 0);
    }

    #[test]
    fn cropped_trajectory_gap_charges_only_the_retained_report_indices() {
        use clicksync_core::{RawMouseMovementMode, RawMouseRecord, Session, SharedByteBudget};
        let mut session = Session::default_with_metadata(Default::default()).unwrap();
        session.begin_collecting(0, true, false).unwrap();
        for i in 0..16 {
            let dx = if i == 8 { 24 } else { 4 };
            session.append(RawMouseRecord::new(dx, 0, 1000 * i, i + 1, i + 1,
                RawMouseMovementMode::Relative)).unwrap();
        }
        let snapshot = session.snapshot().unwrap();
        let budget = SharedByteBudget::new(64 * snapshot.event_count());
        let lease = budget.try_reserve(64 * snapshot.event_count()).unwrap();
        let gaps = GapIndex::try_trajectory(&snapshot, clicksync_chart::TimeBasis::RawCapture,
            Some((0.0, 0.0)), Some(lease), &|| false).unwrap();
        assert_eq!(gaps.trajectory_all_source_indices(), [8]);
        assert!(gaps.trajectory_source_indices().is_empty());
        let indices = gaps.all_trajectory_when_filtered.as_ref().unwrap();
        assert_eq!(budget.reserved_bytes(), indices.capacity() * size_of::<usize>());
        drop(gaps);
        assert_eq!(budget.reserved_bytes(), 0);
    }

    #[test]
    fn visible_gaps_include_crossings_but_not_zero_width_boundary_contacts() {
        let index = GapIndex::new(vec![[1.0, 8.0], [10.0, 14.0], [20.0, 30.0]], None);
        assert_eq!(
            index.query(7.0, 12.0),
            GapStatistics {
                count: 2,
                mean_ms: Some(5.5)
            }
        );
        assert_eq!(index.query(8.0, 10.0), GapStatistics::default());
        assert_eq!(index.query(2.0, 3.0).mean_ms, Some(7.0));
        assert_eq!(index.query(40.0, 50.0), GapStatistics::default());
        assert_eq!(index.query(10.0, 10.0), GapStatistics::default());
        assert_eq!(index.query(f64::NAN, 10.0), GapStatistics::default());
        assert_eq!(
            GapIndex::default().query(0.0, 1.0),
            GapStatistics::default()
        );
        for (start, end) in [(8.0, 10.0), (10.0, 10.0), (f64::NAN, 10.0)] {
            index.for_each_visible(start, end, |_| panic!("no visible gap"));
        }
    }

    #[test]
    fn independent_endpoint_sums_match_brute_force_with_nested_and_duplicate_intervals() {
        let gaps = [
            [1.0, 100.0],
            [2.0, 5.0],
            [1.0, 8.0],
            [20.0, 22.0],
            [2.0, 5.0],
        ];
        let index = GapIndex::new(gaps.to_vec(), None);
        for start in -1..103 {
            for width in [1, 4, 12, 100] {
                let (start, end) = (start as f64, (start + width) as f64);
                let visible: Vec<_> = gaps
                    .iter()
                    .filter(|gap| gap[0] < end && gap[1] > start)
                    .collect();
                let expected = GapStatistics {
                    count: visible.len(),
                    mean_ms: (!visible.is_empty()).then(|| {
                        visible.iter().map(|gap| gap[1] - gap[0]).sum::<f64>()
                            / visible.len() as f64
                    }),
                };
                assert_eq!(index.query(start, end), expected, "{start}..{end}");
                let mut marked = Vec::new();
                index.for_each_visible(start, end, |gap| marked.push(gap));
                marked.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
                let mut visible: Vec<_> = visible.into_iter().copied().collect();
                visible.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
                assert_eq!(marked, visible, "{start}..{end}");
            }
        }
    }

    #[test]
    fn narrow_window_drawing_prunes_history_even_with_a_long_crossing_gap() {
        let count = 1 << 18;
        let mut gaps: Vec<_> = (0..count)
            .map(|i| [i as f64 * 2.0, i as f64 * 2.0 + 1.0])
            .collect();
        gaps.push([0.0, count as f64 * 2.0]);
        let index = GapIndex::new(gaps, None);
        let start = count as f64;
        let mut visible = Vec::new();
        let visits = index.for_each_visible(start, start + 0.5, |gap| visible.push(gap));
        assert_eq!(visible, [[0.0, count as f64 * 2.0], [start, start + 1.0]]);
        assert_eq!(index.query(start, start + 0.5).count, visible.len());
        assert!(visits < 128, "narrow window visited {visits}/{count} nodes");
        assert_eq!(
            index.for_each_visible(-2.0, -1.0, |_| panic!("outside history")),
            1
        );
    }
}
