//! Native-pixel occupancy across immutable blocks; exact source geometry stays separate.
use super::*;
use std::{cmp::Reverse, collections::BinaryHeap};

#[derive(Clone, Copy)]
struct Point {
    order: u64,
    value: Instance,
    key: clicksync_chart::gpu::BlockKey,
}
struct Cell {
    count: u32,
    keep: [Point; 6], // first, last, min/max X, min/max Y
}
impl Cell {
    fn push(&mut self, point: Point) {
        self.count += 1;
        self.keep[1] = point;
        for axis in 0..2 {
            let min = 2 + axis * 2;
            if point.value.a[axis] < self.keep[min].value.a[axis] {
                self.keep[min] = point;
            }
            if point.value.a[axis] > self.keep[min + 1].value.a[axis] {
                self.keep[min + 1] = point;
            }
        }
    }
}

pub(super) struct Spatial {
    cells: [HashMap<(u32, i64, i64), Cell>; 64],
    drain_shard: usize,
    prepared_storage: bool,
    draining: Option<std::collections::hash_map::IntoIter<(u32, i64, i64), Cell>>,
    selected: Vec<Point>,
    order: u64,
    next_sort: usize,
    merging: bool,
    heap: BinaryHeap<Reverse<(u64, usize, usize)>>,
    leases: Vec<clicksync_core::BudgetReservation>,
    table_reserved: [usize; 64],
}
impl Spatial {
    pub(super) fn new() -> Self {
        Self {
            cells: std::array::from_fn(|_| HashMap::new()),
            drain_shard: 0,
            prepared_storage: false,
            draining: None,
            selected: Vec::new(),
            order: 0,
            next_sort: 0,
            merging: false,
            heap: BinaryHeap::new(),
            leases: Vec::new(),
            table_reserved: [0; 64],
        }
    }
    pub(super) fn collect(
        &mut self,
        block: &PreparedBlock,
        spec: &RenderSpec,
        budget: &Arc<clicksync_core::SharedByteBudget>,
    ) -> Result<usize, DisplayError> {
        let ox = block.origin.x.relative_to(spec.viewport.origin.x);
        let oy = block.origin.y.relative_to(spec.viewport.origin.y);
        let margin = f64::from(spec.radius.max(spec.line_width) + 1.0);
        let mut visible = 0;
        for instance in block.instances.iter() {
            if instance.kind != 0 {
                return Err("trajectory display expected points".into());
            }
            let x = ox + f64::from(instance.a[0]);
            let y = oy + f64::from(instance.a[1]);
            let px = x / spec.viewport.width * f64::from(spec.width);
            let py = y / spec.viewport.height * f64::from(spec.height);
            self.order += 1;
            if px < -margin
                || py < -margin
                || px > f64::from(spec.width) + margin
                || py > f64::from(spec.height) + margin
            {
                continue;
            }
            visible += 1;
            let point = Point {
                order: self.order,
                value: Instance::point(x as f32, y as f32),
                key: block.key,
            };
            let key = (block.key.kind, px.floor() as i64, py.floor() as i64);
            let shard = ((key.1 as u64).wrapping_mul(0x9e3779b1)
                ^ (key.2 as u64).wrapping_mul(0x85ebca6b)
                ^ u64::from(key.0)) as usize
                % 64;
            let cells = &mut self.cells[shard];
            if let Some(cell) = cells.get_mut(&key) {
                cell.push(point);
                continue;
            }
            if cells.len() == cells.capacity() {
                // Reserve before growth, including table slack, control bytes and headers.
                let capacity = (cells.capacity() * 2 + 16).max(16);
                let bytes = capacity * (std::mem::size_of::<Cell>() + 64);
                let lease = budget.try_reserve(bytes - self.table_reserved[shard])?;
                cells.try_reserve(1)?;
                self.table_reserved[shard] = bytes;
                self.leases.push(lease);
            }
            cells.insert(
                key,
                Cell {
                    count: 1,
                    keep: [point; 6],
                },
            );
        }
        Ok(visible)
    }
    /// Harvest, sort short runs and merge in separate bounded turns.
    pub(super) fn prepare(
        &mut self,
        budget: &Arc<clicksync_core::SharedByteBudget>,
    ) -> Result<bool, DisplayError> {
        let started = Instant::now();
        if !self.prepared_storage {
            self.prepared_storage = true;
            let count = self
                .cells
                .iter()
                .map(|c| c.len())
                .sum::<usize>()
                .checked_mul(6)
                .ok_or("spatial directory overflow")?;
            self.leases.push(budget.try_reserve(
                count * std::mem::size_of::<Point>()
                    + count.div_ceil(GEOMETRY_BLOCK)
                        * std::mem::size_of::<Reverse<(u64, usize, usize)>>(),
            )?);
            self.selected.try_reserve_exact(count)?;
            self.heap
                .try_reserve_exact(count.div_ceil(GEOMETRY_BLOCK))?;
            self.draining = Some(std::mem::take(&mut self.cells[0]).into_iter());
        }
        if let Some(cells) = &mut self.draining {
            for _ in 0..GEOMETRY_BLOCK {
                let Some((_, mut cell)) = cells.next() else {
                    self.drain_shard += 1;
                    if self.drain_shard == 64 {
                        self.draining = None;
                        break;
                    }
                    *cells = std::mem::take(&mut self.cells[self.drain_shard]).into_iter();
                    continue;
                };
                cell.keep.sort_unstable_by_key(|p| p.order);
                let unique = cell
                    .keep
                    .windows(2)
                    .filter(|p| p[0].order != p[1].order)
                    .count()
                    + 1;
                let mut previous = None;
                let first = cell.keep[0].order;
                for mut point in cell.keep {
                    if previous == Some(point.order) {
                        continue;
                    }
                    previous = Some(point.order);
                    if point.order == first && cell.count as usize > unique {
                        point.value.kind = 5;
                        point.value.b = [(cell.count as usize - unique + 1) as f32, 0.0];
                    }
                    self.selected.push(point);
                }
            }
            // Harvest one bounded cell batch, not a clock read for every cell.
            if self.draining.is_some() {
                return Ok(false);
            }
            if started.elapsed() >= Duration::from_millis(2) {
                return Ok(false);
            }
        }
        while self.next_sort < self.selected.len() {
            let start = self.next_sort;
            let end = (start + GEOMETRY_BLOCK).min(self.selected.len());
            self.selected[start..end].sort_unstable_by_key(|p| p.order);
            self.heap
                .push(Reverse((self.selected[start].order, start, end)));
            self.next_sort = end;
            if started.elapsed() >= Duration::from_millis(2) {
                return Ok(false);
            }
        }
        self.merging = true;
        Ok(true)
    }
    pub(super) fn prepared(&self) -> bool {
        self.merging
    }
    pub(super) fn next(&mut self) -> Option<(Instance, clicksync_chart::gpu::BlockKey)> {
        let Reverse((_, index, end)) = self.heap.pop()?;
        if index + 1 < end {
            self.heap
                .push(Reverse((self.selected[index + 1].order, index + 1, end)));
        }
        let point = self.selected[index];
        Some((point.value, point.key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::lod::tests::{block, spec};

    fn drain(
        spatial: &mut Spatial,
        budget: &Arc<clicksync_core::SharedByteBudget>,
    ) -> Vec<(Instance, clicksync_chart::gpu::BlockKey)> {
        while !spatial.prepare(budget).unwrap() {}
        std::iter::from_fn(|| spatial.next()).collect()
    }

    #[test]
    fn viewport_cells_merge_across_blocks_without_losing_count_order_or_extrema() {
        let budget = clicksync_core::SharedByteBudget::new(LIMIT);
        let mut spatial = Spatial::new();
        for id in 0..3 {
            let mut source = (*block(
                (0..1024)
                    .map(|i| {
                        let n = id * 1024 + i;
                        Instance::point((n % 5) as f32 + 1.0, (n % 7) as f32 + 1.0)
                    })
                    .collect(),
            ))
            .clone();
            source.key.id = id;
            assert_eq!(spatial.collect(&source, &spec(), &budget).unwrap(), 1024);
        }
        let selected = drain(&mut spatial, &budget);
        assert!(selected.len() <= 6);
        assert_eq!(
            selected
                .iter()
                .map(|(p, _)| if p.kind == 5 { p.b[0] as usize } else { 1 })
                .sum::<usize>(),
            3072
        );
        assert!(selected.windows(2).all(|p| p[0].1.id <= p[1].1.id));
        assert_eq!(selected.first().unwrap().0.a, [1.0, 1.0]);
        assert_eq!(selected.last().unwrap().0.a, [2.0, 6.0]);
        for (axis, value) in [(0, 1.0), (0, 5.0), (1, 1.0), (1, 7.0)] {
            assert!(selected.iter().any(|(point, _)| point.a[axis] == value));
        }
        drop(spatial);
        assert_eq!(budget.reserved_bytes(), 0);
    }

    #[test]
    fn distinct_layer_tags_and_offscreen_points_do_not_mix_density() {
        let budget = clicksync_core::SharedByteBudget::new(LIMIT);
        let mut spatial = Spatial::new();
        for tag in [0, 1 << 16] {
            let mut source = (*block(vec![Instance::point(1.0, 1.0); 128])).clone();
            source.key.kind = tag;
            spatial.collect(&source, &spec(), &budget).unwrap();
        }
        let outside = block(vec![Instance::point(-1000.0, -1000.0); 128]);
        assert_eq!(spatial.collect(&outside, &spec(), &budget).unwrap(), 0);
        let selected = drain(&mut spatial, &budget);
        for tag in [0, 1 << 16] {
            assert_eq!(
                selected
                    .iter()
                    .filter(|(_, key)| key.kind == tag)
                    .map(|(p, _)| if p.kind == 5 { p.b[0] as usize } else { 1 })
                    .sum::<usize>(),
                128
            );
        }
    }

    #[test]
    fn failed_growth_and_cancelled_scratch_release_all_leases() {
        let budget = clicksync_core::SharedByteBudget::new(LIMIT);
        let source = block(vec![Instance::point(1.0, 1.0); 1024]);
        let mut spatial = Spatial::new();
        let blocker = budget.try_reserve(budget.available_bytes()).unwrap();
        assert!(spatial.collect(&source, &spec(), &budget).is_err());
        assert!(spatial.cells.iter().all(HashMap::is_empty));
        drop(blocker);
        drop(spatial);
        assert_eq!(budget.reserved_bytes(), 0);
        let mut spatial = Spatial::new();
        spatial.collect(&source, &spec(), &budget).unwrap();
        assert!(budget.reserved_bytes() > 0);
        drop(spatial); // Cancellation drops worker-owned scratch, not source data.
        assert_eq!(budget.reserved_bytes(), 0);
        assert_eq!(source.instances.len(), 1024);
    }
}
