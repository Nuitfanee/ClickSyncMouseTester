use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Coordinate {
    Integer(i64),
    Time { ticks: u64, frequency: u64 },
    Scalar(f64),
}

#[cfg(test)]
mod allocation_tests {
    use super::*;

    fn sample(index: usize) -> Sample {
        Sample { source_index: index, segment_id: 0, point: Point {
            x: Coordinate::Integer(index as i64), y: Coordinate::Integer(2),
        } }
    }

    #[test]
    fn failed_replacement_rolls_back_and_old_readers_own_their_allocation() {
        let budget = clicksync_core::SharedByteBudget::new(1 << 20);
        let mut store = GeometryStore::new(1024);
        store.set_budget(budget.clone());
        store.replace_from(0, (0..1024).map(sample), 1).unwrap();
        let old = store.blocks()[0].clone();
        let used = budget.reserved_bytes();
        let held = budget.try_reserve(budget.available_bytes()).unwrap();
        assert_eq!(store.replace_from(1000, (1000..2048).map(sample), 2),
            Err(crate::ChartError::BudgetExceeded));
        assert!(Arc::ptr_eq(&old, &store.blocks()[0]));
        drop(held);
        assert_eq!(budget.reserved_bytes(), used);
        store.replace_from(1000, (1000..2048).map(sample), 2).unwrap();
        assert_eq!(store.samples().count(), 2048);
        drop(store);
        assert_eq!(budget.reserved_bytes(), used);
        drop(old);
        assert_eq!(budget.reserved_bytes(), 0);
    }

    #[test]
    fn deep_clone_owns_an_independent_lease_and_can_fail_without_leaking() {
        let budget = clicksync_core::SharedByteBudget::new(1 << 20);
        let mut store = GeometryStore::new(1024);
        store.set_budget(budget.clone());
        store.replace_from(0, (0..1024).map(sample), 1).unwrap();
        let first = budget.reserved_bytes();
        let copy = (*store.blocks()[0]).clone();
        assert_eq!(&copy, &*store.blocks()[0]);
        assert_eq!(budget.reserved_bytes(), first * 2);
        let held = budget.try_reserve(budget.available_bytes()).unwrap();
        assert_eq!(copy.try_clone().unwrap_err(), crate::ChartError::BudgetExceeded);
        drop(held);
        drop(store);
        assert_eq!(budget.reserved_bytes(), first);
        drop(copy);
        assert_eq!(budget.reserved_bytes(), 0);
    }
}

impl Coordinate {
    pub fn value(self) -> f64 {
        match self {
            Self::Integer(value) => value as f64,
            Self::Time { ticks, frequency } => ticks as f64 * 1000.0 / frequency as f64,
            Self::Scalar(value) => value,
        }
    }

    /// Subtract integers/ticks before conversion, including above 2^53.
    pub fn relative_to(self, origin: Self) -> f64 {
        match (self, origin) {
            (Self::Integer(value), Self::Integer(base)) => (value as i128 - base as i128) as f64,
            (
                Self::Time { ticks, frequency },
                Self::Time {
                    ticks: base,
                    frequency: base_frequency,
                },
            ) if frequency == base_frequency => {
                (ticks as i128 - base as i128) as f64 * 1000.0 / frequency as f64
            }
            _ => self.value() - origin.value(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: Coordinate,
    pub y: Coordinate,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub source_index: usize,
    pub segment_id: u32,
    pub point: Point,
}

#[derive(Debug)]
pub struct GeometryBlock {
    pub id: usize,
    pub content_version: u64,
    pub source_range: Range<usize>,
    pub origin: Point,
    /// A connector belongs to this block, not to the preceding block.
    pub connector: Option<Sample>,
    pub samples: Vec<Sample>,
    pub relative_points: Vec<[f64; 2]>,
    /// Bounds in local coordinates include the connector.
    pub bounds: [f64; 4],
    /// Shared with this immutable allocation, not with an engine/result lifetime.
    pub allocation: Option<Arc<clicksync_core::BudgetReservation>>,
}

impl PartialEq for GeometryBlock {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.content_version == other.content_version
            && self.source_range == other.source_range && self.origin == other.origin
            && self.connector == other.connector && self.samples == other.samples
            && self.relative_points == other.relative_points && self.bounds == other.bounds
    }
}

impl Clone for GeometryBlock {
    fn clone(&self) -> Self {
        self.try_clone().expect("geometry clone allocation failed; use try_clone for recoverable admission")
    }
}

impl GeometryBlock {
    /// Deep copies own their allocation lease. Normal render/cache consumers
    /// clone Arc<GeometryBlock> instead and share the original immutable payload.
    pub fn try_clone(&self) -> Result<Self, crate::ChartError> {
        let bytes = self.samples.len().checked_mul(std::mem::size_of::<Sample>())
            .and_then(|n| n.checked_add(self.relative_points.len() * std::mem::size_of::<[f64; 2]>()))
            .and_then(|n| n.checked_add(std::mem::size_of::<Self>() + 16))
            .ok_or(crate::ChartError::AllocationFailed)?;
        let allocation = self.allocation.as_ref().map(|lease| lease.budget().try_reserve(bytes).map(Arc::new))
            .transpose().map_err(|_| crate::ChartError::BudgetExceeded)?;
        let mut samples = Vec::new();
        let mut relative_points = Vec::new();
        samples.try_reserve_exact(self.samples.len()).map_err(|_| crate::ChartError::AllocationFailed)?;
        relative_points.try_reserve_exact(self.relative_points.len()).map_err(|_| crate::ChartError::AllocationFailed)?;
        samples.extend_from_slice(&self.samples);
        relative_points.extend_from_slice(&self.relative_points);
        Ok(Self { id: self.id, content_version: self.content_version,
            source_range: self.source_range.clone(), origin: self.origin, connector: self.connector,
            samples, relative_points, bounds: self.bounds, allocation })
    }

    fn new(id: usize, version: u64, samples: Vec<Sample>, previous: Option<Sample>,
        allocation: Option<Arc<clicksync_core::BudgetReservation>>,
    ) -> Result<Self, crate::ChartError> {
        let first = samples[0];
        let connector = previous.filter(|p| p.segment_id == first.segment_id);
        let origin = first.point;
        let mut relative_points = Vec::new();
        relative_points.try_reserve_exact(samples.capacity())
            .map_err(|_| crate::ChartError::AllocationFailed)?;
        relative_points.extend(samples.iter().map(|s| [
            s.point.x.relative_to(origin.x), s.point.y.relative_to(origin.y),
        ]));
        let mut bounds = [0.0_f64; 4];
        for p in relative_points.iter().copied().chain(connector.map(|s| {
            [
                s.point.x.relative_to(origin.x),
                s.point.y.relative_to(origin.y),
            ]
        })) {
            bounds[0] = bounds[0].min(p[0]);
            bounds[1] = bounds[1].max(p[0]);
            bounds[2] = bounds[2].min(p[1]);
            bounds[3] = bounds[3].max(p[1]);
        }
        Ok(Self {
            id,
            content_version: version,
            source_range: first.source_index..samples.last().unwrap().source_index + 1,
            origin,
            connector,
            samples,
            relative_points,
            bounds,
            allocation,
        })
    }

    /// Breaks do not become line segments. Repeated/zero-length points remain.
    pub fn segments(&self) -> impl Iterator<Item = (Sample, Sample)> + '_ {
        self.connector
            .map(|p| (p, self.samples[0]))
            .into_iter()
            .chain(self.samples.windows(2).map(|w| (w[0], w[1])))
            .filter(|(a, b)| a.segment_id == b.segment_id)
    }
}

#[derive(Clone, Debug)]
pub struct GeometryStore {
    capacity: usize,
    blocks: Vec<Arc<GeometryBlock>>,
    budget: Option<Arc<clicksync_core::SharedByteBudget>>,
}

impl GeometryStore {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0);
        Self {
            capacity,
            blocks: Vec::new(),
            budget: None,
        }
    }

    pub(crate) fn set_budget(&mut self, budget: Arc<clicksync_core::SharedByteBudget>) {
        self.budget = Some(budget);
    }

    pub fn blocks(&self) -> &[Arc<GeometryBlock>] {
        &self.blocks
    }

    pub(crate) fn block_capacity(&self) -> usize { self.capacity }
    pub(crate) fn budget(&self) -> Option<&Arc<clicksync_core::SharedByteBudget>> { self.budget.as_ref() }

    pub fn samples(&self) -> impl Iterator<Item = Sample> + '_ {
        self.blocks.iter().flat_map(|b| b.samples.iter().copied())
    }

    pub(crate) fn replace_from(
        &mut self,
        from: usize,
        replacement: impl Iterator<Item = Sample>,
        version: u64,
    ) -> Result<Range<usize>, crate::ChartError> {
        let mut replacement = replacement.peekable();
        let mut first = self.blocks.partition_point(|b| b.source_range.end <= from);
        if first == self.blocks.len()
            && first > 0
            && self.blocks[first - 1].samples.len() < self.capacity
            && replacement.peek().is_some_and(|sample| {
                self.blocks[first - 1].samples.last().unwrap().segment_id == sample.segment_id
            })
        {
            first -= 1;
        }
        let head = self
            .blocks
            .get(first)
            .map(|b| &b.samples[..b.samples.partition_point(|s| s.source_index < from)])
            .unwrap_or_default();
        let mut input = head.iter().copied().chain(replacement).peekable();
        let mut previous = first.checked_sub(1)
            .and_then(|i| self.blocks[i].samples.last()).copied();
        let mut added = Vec::new();
        while let Some(first_sample) = input.peek().copied() {
            let capacity = input.size_hint().1.unwrap_or(self.capacity).min(self.capacity).max(1);
            let bytes = capacity.checked_mul(std::mem::size_of::<Sample>() + 16)
                .and_then(|n| n.checked_add(std::mem::size_of::<GeometryBlock>() + 16))
                .ok_or(crate::ChartError::AllocationFailed)?;
            let allocation = self.budget.as_ref().map(|budget|
                budget.try_reserve(bytes).map(Arc::new).map_err(|_| crate::ChartError::BudgetExceeded)
            ).transpose()?;
            let mut samples = Vec::new();
            samples.try_reserve_exact(capacity).map_err(|_| crate::ChartError::AllocationFailed)?;
            while samples.len() < capacity && input.peek().is_some_and(|s| s.segment_id == first_sample.segment_id) {
                samples.push(input.next().expect("peeked sample"));
            }
            let last = samples.last().copied();
            let block = GeometryBlock::new(first + added.len(), version, samples, previous, allocation)?;
            added.try_reserve(1).map_err(|_| crate::ChartError::AllocationFailed)?;
            added.push(Arc::new(block));
            previous = last;
        }
        // Commit only after every replacement allocation succeeded. A failed
        // reservation drops the staged blocks and leaves the old geometry intact.
        self.blocks.try_reserve(first + added.len() - self.blocks.len().min(first + added.len()))
            .map_err(|_| crate::ChartError::AllocationFailed)?;
        self.blocks.truncate(first);
        self.blocks.extend(added);
        Ok(first..self.blocks.len())
    }
}
