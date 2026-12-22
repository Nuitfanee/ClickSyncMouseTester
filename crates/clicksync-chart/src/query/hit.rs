//! Exact nearest-sample lookup. Trees are prepared on the analysis worker and
//! reuse immutable geometry blocks; pointer movement only traverses bounds.
use crate::{GeometryBlock, Point, Sample};
use std::{collections::HashMap, sync::Arc};

const LEAF_SAMPLES: usize = 32;
// Keep daily sessions exact even when capture breaks created many small blocks.
const CARD_EXACT_SAMPLES: usize = 128 * 1024;
const CARD_SPLITS: u8 = 2;
const CARD_STRATA: usize = 4;

#[derive(Clone)]
struct Node {
    bounds: [f64; 4],
    range: std::ops::Range<usize>,
    children: Option<(usize, usize)>,
    first_source: usize,
}

impl Node {
    fn covered_samples(&self, rect: [f64; 4]) -> Option<usize> {
        let [left, right, low, high] = rect;
        let [min_x, max_x, min_y, max_y] = self.bounds;
        if max_x < left || min_x > right || max_y < low || min_y > high {
            Some(0)
        } else if left <= min_x && max_x <= right && low <= min_y && max_y <= high {
            Some(self.range.len())
        } else {
            None
        }
    }
}

struct BlockIndex {
    geometry: Arc<GeometryBlock>,
    order: Vec<usize>,
    nodes: Vec<Node>,
    ordered_x: bool,
    _allocation: Option<clicksync_core::BudgetReservation>,
}

impl BlockIndex {
    fn new(geometry: Arc<GeometryBlock>) -> Result<Self, crate::ChartError> {
        let nodes = geometry
            .samples
            .len()
            .div_ceil(LEAF_SAMPLES)
            .next_power_of_two()
            * 2
            - 1;
        let bytes = geometry.samples.len() * std::mem::size_of::<usize>()
            + nodes * std::mem::size_of::<Node>() + std::mem::size_of::<Self>() + 16;
        let allocation = geometry.allocation.as_ref().map(|lease| lease.budget().try_reserve(bytes))
            .transpose().map_err(|_| crate::ChartError::BudgetExceeded)?;
        let mut order = Vec::new();
        order.try_reserve_exact(geometry.samples.len()).map_err(|_| crate::ChartError::AllocationFailed)?;
        order.extend(0..geometry.samples.len());
        let mut node_values = Vec::new();
        node_values.try_reserve_exact(nodes).map_err(|_| crate::ChartError::AllocationFailed)?;
        let mut index = Self {
            order,
            geometry,
            nodes: node_values,
            ordered_x: false,
            _allocation: allocation,
        };
        // Ordered X partitions need no permutation. The spatial Y partitions
        // must remain available for tall data and anisotropic hover queries.
        let ordered = index
            .geometry
            .relative_points
            .windows(2)
            .all(|p| p[0][0].total_cmp(&p[1][0]).is_le());
        index.ordered_x = ordered;
        index.build(0..index.order.len(), ordered);
        Ok(index)
    }

    fn build(&mut self, range: std::ops::Range<usize>, ordered: bool) -> usize {
        let spatial_split = range.len() > LEAF_SAMPLES;
        if ordered
            && spatial_split
            && self.geometry.relative_points[range.end - 1][0]
                - self.geometry.relative_points[range.start][0]
                >= self.geometry.bounds[3] - self.geometry.bounds[2]
        {
            let node = self.nodes.len();
            self.nodes.push(Node {
                bounds: [0.0; 4],
                range: range.clone(),
                children: None,
                first_source: usize::MAX,
            });
            let middle = range.start + range.len() / 2;
            let left = self.build(range.start..middle, true);
            let right = self.build(middle..range.end, true);
            let a = &self.nodes[left];
            let b = &self.nodes[right];
            self.nodes[node] = Node {
                bounds: [
                    a.bounds[0].min(b.bounds[0]),
                    a.bounds[1].max(b.bounds[1]),
                    a.bounds[2].min(b.bounds[2]),
                    a.bounds[3].max(b.bounds[3]),
                ],
                first_source: a.first_source.min(b.first_source),
                range,
                children: Some((left, right)),
            };
            return node;
        }
        let mut bounds = [
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut first_source = usize::MAX;
        for &i in &self.order[range.clone()] {
            let p = self.geometry.relative_points[i];
            bounds[0] = bounds[0].min(p[0]);
            bounds[1] = bounds[1].max(p[0]);
            bounds[2] = bounds[2].min(p[1]);
            bounds[3] = bounds[3].max(p[1]);
            first_source = first_source.min(self.geometry.samples[i].source_index);
        }
        let node = self.nodes.len();
        self.nodes.push(Node {
            bounds,
            range: range.clone(),
            children: None,
            first_source,
        });
        if spatial_split {
            let axis = usize::from(bounds[3] - bounds[2] > bounds[1] - bounds[0]);
            let middle = range.start + range.len() / 2;
            let points = &self.geometry.relative_points;
            let ordered = ordered && axis == 0;
            if !ordered {
                self.order[range.clone()].select_nth_unstable_by(range.len() / 2, |a, b| {
                    points[*a][axis].total_cmp(&points[*b][axis]).then(a.cmp(b))
                });
            }
            let left = self.build(range.start..middle, ordered);
            let right = self.build(middle..range.end, ordered);
            self.nodes[node].children = Some((left, right));
        }
        node
    }

    fn search(
        &self,
        node: usize,
        target: [f64; 2],
        scale: [f64; 2],
        best: &mut Option<(f64, Sample)>,
    ) {
        let entry = &self.nodes[node];
        let lower = distance_to_bounds(entry.bounds, target, scale);
        if best.is_some_and(|(distance, sample)| {
            lower > distance || (lower == distance && entry.first_source >= sample.source_index)
        }) {
            return;
        }
        if let Some((left, right)) = entry.children {
            let a = distance_to_bounds(self.nodes[left].bounds, target, scale);
            let b = distance_to_bounds(self.nodes[right].bounds, target, scale);
            let (first, second) = if a <= b { (left, right) } else { (right, left) };
            self.search(first, target, scale, best);
            self.search(second, target, scale, best);
        } else {
            for &i in &self.order[entry.range.clone()] {
                let p = self.geometry.relative_points[i];
                let distance = ((p[0] - target[0]) * scale[0]).powi(2)
                    + ((p[1] - target[1]) * scale[1]).powi(2);
                let sample = self.geometry.samples[i];
                if best.is_none_or(|(d, s)| {
                    distance < d || (distance == d && sample.source_index < s.source_index)
                }) {
                    *best = Some((distance, sample));
                }
            }
        }
    }

    fn time_bounds(&self, node: usize, range: [f64; 2], result: &mut Option<[f64; 4]>) {
        let entry = &self.nodes[node];
        if entry.bounds[1] < range[0] || entry.bounds[0] > range[1] {
            return;
        }
        if range[0] <= entry.bounds[0] && entry.bounds[1] <= range[1] {
            merge_bounds(result, entry.bounds);
        } else if let Some((left, right)) = entry.children {
            self.time_bounds(left, range, result);
            self.time_bounds(right, range, result);
        } else {
            for &index in &self.order[entry.range.clone()] {
                let [x, y] = self.geometry.relative_points[index];
                if (range[0]..=range[1]).contains(&x) {
                    merge_bounds(result, [x, x, y, y]);
                }
            }
        }
    }

    fn rect_relative_to_block(&self, origin: Point, [left, right, low, high]: [f64; 4]) -> [f64; 4] {
        let dx = self.geometry.origin.x.relative_to(origin.x);
        let dy = self.geometry.origin.y.relative_to(origin.y);
        [left - dx, right - dx, low - dy, high - dy]
    }

    fn count_in_rect(&self, node: usize, rect: [f64; 4], limit: usize) -> usize {
        let entry = &self.nodes[node];
        if let Some(count) = entry.covered_samples(rect) {
            return count.min(limit);
        }
        if let Some((first, second)) = entry.children {
            let count = self.count_in_rect(first, rect, limit);
            if count == limit {
                return count;
            }
            return count + self.count_in_rect(second, rect, limit - count);
        }
        let [left, right, low, high] = rect;
        self.order[entry.range.clone()]
            .iter()
            .filter(|&&index| {
                let [x, y] = self.geometry.relative_points[index];
                (left..=right).contains(&x) && (low..=high).contains(&y)
            })
            .take(limit)
            .count()
    }

    /// Keep whole cells exact. A boundary cell uses the same representatives
    /// for all candidate rectangles, so moving an edge never resamples a card.
    fn card_count(&self, node: usize, splits: u8, rect: [f64; 4], limit: usize) -> usize {
        let cell = &self.nodes[node];
        if let Some(count) = cell.covered_samples(rect) {
            return count.min(limit);
        }
        if let Some((left, right)) = cell.children && splits > 0 {
            let count = self.card_count(left, splits - 1, rect, limit);
            return if count == limit {
                count
            } else {
                count + self.card_count(right, splits - 1, rect, limit - count)
            };
        }
        let [left, right, low, high] = rect;
        let range = &self.order[cell.range.clone()];
        // The KD permutation groups nearby points; these strata represent
        // different regions of this block rather than borrowing another block's density.
        let mut count = 0;
        for group in range.chunks(range.len().div_ceil(CARD_STRATA)) {
            let [x, y] = self.geometry.relative_points[group[group.len() / 2]];
            if left <= x && x <= right && low <= y && y <= high {
                count += group.len().min(limit - count);
                if count == limit {
                    break;
                }
            }
        }
        count
    }
}

fn merge_bounds(result: &mut Option<[f64; 4]>, bounds: [f64; 4]) {
    *result = Some(result.map_or(bounds, |old| {
        [
            old[0].min(bounds[0]),
            old[1].max(bounds[1]),
            old[2].min(bounds[2]),
            old[3].max(bounds[3]),
        ]
    }));
}

fn distance_to_bounds(bounds: [f64; 4], point: [f64; 2], scale: [f64; 2]) -> f64 {
    ((point[0] - point[0].clamp(bounds[0], bounds[1])) * scale[0]).powi(2)
        + ((point[1] - point[1].clamp(bounds[2], bounds[3])) * scale[1]).powi(2)
}

#[derive(Default)]
pub struct HitIndex {
    blocks: Vec<Arc<BlockIndex>>,
    samples: usize,
}

impl HitIndex {
    /// Admit the directory before cooperative block preparation. The producing
    /// scene owns its directory lease; each block index owns its payload lease.
    pub fn try_with_capacity(blocks: usize) -> Result<Self, crate::ChartError> {
        let mut result = Self::default();
        result.blocks.try_reserve_exact(blocks).map_err(|_| crate::ChartError::AllocationFailed)?;
        Ok(result)
    }
    /// Append one exact block while sharing a matching preceding index entry.
    /// Used by cooperative producers; querying never sees an unfinished index.
    pub fn push_block(&mut self, geometry: Arc<GeometryBlock>, previous: Option<&Self>) -> Result<(), crate::ChartError> {
        let index = previous.and_then(|old| old.blocks.get(self.blocks.len()))
            .filter(|old| Arc::ptr_eq(&old.geometry, &geometry));
        let block = if let Some(old) = index { old.clone() } else { Arc::new(BlockIndex::new(geometry)?) };
        self.blocks.try_reserve(1).map_err(|_| crate::ChartError::AllocationFailed)?;
        self.samples += block.geometry.samples.len();
        self.blocks.push(block);
        Ok(())
    }

    /// Index payload only; referenced geometry blocks are shared with the scene.
    pub fn cached_index_bytes(&self) -> usize {
        self.blocks.capacity() * std::mem::size_of::<Arc<BlockIndex>>()
            + self
                .blocks
                .iter()
                .map(|block| {
                    std::mem::size_of::<BlockIndex>()
                        + block.order.capacity() * std::mem::size_of::<usize>()
                        + block.nodes.capacity() * std::mem::size_of::<Node>()
                })
                .sum::<usize>()
    }

    pub fn prepare(blocks: &[Arc<GeometryBlock>], previous: Option<&Self>) -> Self {
        Self::try_prepare(blocks, previous).expect("hit index allocation")
    }

    pub fn try_prepare(blocks: &[Arc<GeometryBlock>], previous: Option<&Self>) -> Result<Self, crate::ChartError> {
        // Geometry ids are local to each metric. Pointer identity also survives
        // insertion of new primary blocks before the secondary metric's blocks.
        let previous: HashMap<_, _> = previous
            .into_iter()
            .flat_map(|p| p.blocks.iter())
            .map(|block| (Arc::as_ptr(&block.geometry), block))
            .collect();
        let mut result = Self::default();
        result.blocks.try_reserve_exact(blocks.len()).map_err(|_| crate::ChartError::AllocationFailed)?;
        for block in blocks {
            let index = if let Some(old) = previous.get(&Arc::as_ptr(block)) {
                Arc::clone(old)
            } else { Arc::new(BlockIndex::new(block.clone())?) };
            result.samples += block.samples.len();
            result.blocks.push(index);
        }
        Ok(result)
    }

    /// The target is an offset from `origin` in original data units. Integer
    /// and QPC origins are subtracted before conversion, preserving precision.
    pub fn nearest(
        &self,
        origin: Point,
        offset: [f64; 2],
        pixels_per_unit: [f64; 2],
    ) -> Option<Sample> {
        if offset
            .iter()
            .chain(&pixels_per_unit)
            .any(|v| !v.is_finite())
            || pixels_per_unit.iter().any(|v| *v <= 0.0)
        {
            return None;
        }
        let mut best = None;
        for block in &self.blocks {
            let target = [
                offset[0] - block.geometry.origin.x.relative_to(origin.x),
                offset[1] - block.geometry.origin.y.relative_to(origin.y),
            ];
            block.search(0, target, pixels_per_unit, &mut best);
        }
        best.map(|(_, sample)| sample)
    }

    /// Counts samples inside an inclusive rectangle, stopping at `limit`.
    /// Bounds are `[min_x, max_x, min_y, max_y]` in data units relative to `origin`.
    pub fn count_in_rect(&self, origin: Point, bounds: [f64; 4], limit: usize) -> usize {
        let [left, right, low, high] = bounds;
        if limit == 0 || !(left <= right && low <= high) {
            return 0;
        }
        let mut count = 0;
        for block in &self.blocks {
            let rect = block.rect_relative_to_block(origin, bounds);
            count += block.count_in_rect(0, rect, limit - count);
            if count == limit {
                break;
            }
        }
        count
    }

    /// Occlusion score for placing a card, in report-count units and capped at
    /// `limit`. Only large indexes estimate counts in partially covered
    /// spatial cells; report selection and exact rectangle queries are unchanged.
    pub fn card_occupancy(&self, origin: Point, bounds: [f64; 4], limit: usize) -> usize {
        if self.samples <= CARD_EXACT_SAMPLES {
            return self.count_in_rect(origin, bounds, limit);
        }
        let [left, right, low, high] = bounds;
        if limit == 0 || !(left <= right && low <= high) {
            return 0;
        }
        let mut total = 0;
        for block in &self.blocks {
            let rect = block.rect_relative_to_block(origin, bounds);
            total += block.card_count(0, CARD_SPLITS, rect, limit - total);
            if total == limit {
                break;
            }
        }
        total
    }

    /// Matches the geometry order supplied to `prepare`; reused blocks keep this fact.
    pub fn is_x_ordered(&self, block: usize) -> bool {
        self.blocks.get(block).is_some_and(|block| block.ordered_x)
    }

    /// Exact sample bounds relative to `origin`, optionally restricted in time.
    /// Whole subtrees contribute their cached bounds; only boundary leaves read samples.
    /// Connectors and zero baselines are not samples and do not enlarge the result.
    pub fn time_bounds(
        &self,
        origin: Point,
        window: Option<(crate::Coordinate, f64)>,
    ) -> Option<[f64; 4]> {
        if window.is_some_and(|(_, width)| !width.is_finite() || width < 0.0) {
            return None;
        }
        let mut result = None;
        for block in &self.blocks {
            let mut local = None;
            if let Some((start, width)) = window {
                let start = start.relative_to(block.geometry.origin.x);
                block.time_bounds(0, [start, start + width], &mut local);
            } else {
                local = Some(block.nodes[0].bounds);
            }
            if let Some([left, right, bottom, top]) = local {
                let x = block.geometry.origin.x.relative_to(origin.x);
                let y = block.geometry.origin.y.relative_to(origin.y);
                merge_bounds(&mut result, [x + left, x + right, y + bottom, y + top]);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Coordinate, GeometryStore};

    fn check(points: &[[i64; 2]]) {
        let origin = Point {
            x: Coordinate::Integer(1_i64 << 54),
            y: Coordinate::Integer(-(1_i64 << 54)),
        };
        let samples: Vec<_> = points
            .iter()
            .enumerate()
            .map(|(i, p)| Sample {
                source_index: i * 2,
                segment_id: 1,
                point: Point {
                    x: Coordinate::Integer((1_i64 << 54) + p[0]),
                    y: Coordinate::Integer(-(1_i64 << 54) + p[1]),
                },
            })
            .collect();
        let mut geometry = GeometryStore::new(257);
        geometry.replace_from(0, samples.iter().copied(), 1).unwrap();
        let hit = HitIndex::prepare(geometry.blocks(), None);
        for (index, block) in hit.blocks.iter().enumerate() {
            assert_eq!(
                hit.is_x_ordered(index),
                block
                    .geometry
                    .relative_points
                    .windows(2)
                    .all(|p| p[0][0].total_cmp(&p[1][0]).is_le())
            );
            let mut spatial = BlockIndex {
                geometry: block.geometry.clone(),
                order: (0..block.geometry.samples.len()).collect(),
                nodes: Vec::new(),
                ordered_x: false,
                _allocation: None,
            };
            spatial.build(0..spatial.order.len(), false);
            assert_eq!(block.nodes.len(), spatial.nodes.len());
            for (actual, reference) in block.nodes.iter().zip(&spatial.nodes) {
                assert_eq!(actual.bounds, reference.bounds);
                assert_eq!(actual.children, reference.children);
                assert_eq!(actual.first_source, reference.first_source);
            }
        }
        for scale in [[1.0, 1.0], [0.001, 1000.0], [1000.0, 0.001]] {
            for i in 0..256 {
                let offset = [f64::from(i * 5 - 50), f64::from(i % 23 - 11)];
                let distance = |sample: &Sample| {
                    ((sample.point.x.relative_to(origin.x) - offset[0]) * scale[0]).powi(2)
                        + ((sample.point.y.relative_to(origin.y) - offset[1]) * scale[1]).powi(2)
                };
                let expected = samples.iter().min_by(|a, b| {
                    distance(a)
                        .total_cmp(&distance(b))
                        .then(a.source_index.cmp(&b.source_index))
                });
                assert_eq!(hit.nearest(origin, offset, scale).as_ref(), expected);
            }
        }
        let reused = HitIndex::prepare(geometry.blocks(), Some(&hit));
        for index in 0..geometry.blocks().len() {
            assert_eq!(hit.is_x_ordered(index), reused.is_x_ordered(index));
        }
        assert!(
            reused
                .blocks
                .iter()
                .zip(&hit.blocks)
                .all(|(a, b)| Arc::ptr_eq(a, b))
        );
        if let Some(sample) = samples.last() {
            let from = sample.source_index;
            let mut replacement = *sample;
            replacement.point.y = Coordinate::Integer(-(1_i64 << 54) + 12345);
            geometry.replace_from(from, [replacement].into_iter(), 2).unwrap();
            let changed = HitIndex::prepare(geometry.blocks(), Some(&hit));
            assert!(!Arc::ptr_eq(
                changed.blocks.last().unwrap(),
                hit.blocks.last().unwrap()
            ));
            assert_eq!(
                changed.nearest(
                    origin,
                    [replacement.point.x.relative_to(origin.x), 12345.0],
                    [1.0, 1.0],
                ),
                Some(replacement)
            );
        }
    }

    #[test]
    fn ordered_and_spatial_trees_match_exact_scan_with_ties_and_large_origins() {
        check(&[]);
        check(&[[0, 0]]);
        check(&vec![[5, 5]; 1025]);
        check(&(0..1025).map(|i| [i * 30, i % 7]).collect::<Vec<_>>());
        check(
            &(0..1025)
                .map(|i| [i / 3, (i * 73 % 113) - 56])
                .collect::<Vec<_>>(),
        );
        check(
            &(0..1025)
                .map(|i| [(i * 37 % 109) - 50, (i * 73 % 113) - 56])
                .collect::<Vec<_>>(),
        );
    }

    #[test]
    fn rect_count_matches_capped_scan_across_blocks_at_large_origins() {
        let base = 1_i64 << 54;
        let origin = Point {
            x: Coordinate::Integer(base),
            y: Coordinate::Integer(-base),
        };
        let samples: Vec<_> = (0..400)
            .map(|i| {
                let (x, y) = if i % 4 == 0 {
                    (7, -3)
                } else {
                    (i * 37 % 79 - 39, i * 13 % 61 - 30)
                };
                Sample {
                    source_index: i as usize,
                    segment_id: 1,
                    point: Point {
                        x: Coordinate::Integer(base + x),
                        y: Coordinate::Integer(-base + y),
                    },
                }
            })
            .collect();
        let mut geometry = GeometryStore::new(65);
        geometry.replace_from(0, samples.iter().copied(), 1).unwrap();
        let index = HitIndex::prepare(geometry.blocks(), None);
        for rect in [
            [-39.0, 39.0, -30.0, 30.0],
            [7.0, 7.0, -3.0, -3.0],
            [7.25, 20.5, -3.0, 11.0],
            [-39.0, 39.0, 1.0, 1.0],
            [100.0, 200.0, 10.0, 20.0],
            [1.0, 0.0, -3.0, 3.0],
        ] {
            let count = samples
                .iter()
                .filter(|sample| {
                    (rect[0]..=rect[1]).contains(&sample.point.x.relative_to(origin.x))
                        && (rect[2]..=rect[3]).contains(&sample.point.y.relative_to(origin.y))
                })
                .count();
            for limit in [0, 1, 32, 90, usize::MAX] {
                assert_eq!(index.count_in_rect(origin, rect, limit), count.min(limit));
                assert_eq!(index.card_occupancy(origin, rect, limit), count.min(limit));
            }
        }
    }

    #[test]
    fn fragmented_daily_trajectory_keeps_exact_card_scores() {
        let origin = Point { x: Coordinate::Integer(0), y: Coordinate::Integer(0) };
        let samples = (0..4000).map(|i| {
            // Each capture segment spans the rectangle boundary, but with a
            // different number of points on each side.
            let segment = i / 8;
            let x = i64::from(i % 8 >= 1 + segment % 7);
            Sample {
                source_index: i,
                segment_id: segment as u32,
                point: Point { x: Coordinate::Integer(x), ..origin },
            }
        });
        let mut geometry = GeometryStore::new(1024);
        geometry.replace_from(0, samples, 1).unwrap();
        let index = HitIndex::prepare(geometry.blocks(), None);
        assert!(geometry.blocks().len() > 128);
        let rect = [0.0, 0.0, 0.0, 0.0];
        let exact = index.count_in_rect(origin, rect, usize::MAX);
        assert_eq!(index.card_occupancy(origin, rect, usize::MAX), exact);
    }

    #[test]
    fn large_card_scores_weight_partial_blocks_and_count_full_and_disjoint_blocks_exactly() {
        let base = 1_i64 << 54;
        let origin = Point { x: Coordinate::Integer(base), y: Coordinate::Integer(-base) };
        let count = 256 * 1024 + 13;
        let samples = (0..count).map(|i| {
            let x = match (i / 1024) % 3 {
                0 => 11,
                1 => 0,
                _ if i % 4 == 0 => 0,
                _ => 10,
            };
            Sample {
                source_index: i,
                segment_id: 1,
                point: Point { x: Coordinate::Integer(base + x), ..origin },
            }
        });
        let mut geometry = GeometryStore::new(1024);
        geometry.replace_from(0, samples, 1).unwrap();
        let index = HitIndex::prepare(geometry.blocks(), None);
        let mut incremental = HitIndex::try_with_capacity(geometry.blocks().len()).unwrap();
        for block in geometry.blocks() {
            incremental.push_block(block.clone(), Some(&index)).unwrap();
        }
        assert_eq!(index.samples, count);
        assert_eq!(incremental.samples, count);
        for rect in [
            [0.0, 0.0, 0.0, 0.0],
            [10.0, 11.0, 0.0, 0.0],
            [0.0, 11.0, 0.0, 0.0],
            [12.0, 20.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
        ] {
            // All partially covered blocks share the same 1:3 density in
            // this fixture. The short last block is entirely inside or out.
            let exact = index.count_in_rect(origin, rect, usize::MAX);
            for limit in [0, 1, 6150, 100_000, usize::MAX] {
                assert_eq!(incremental.card_occupancy(origin, rect, limit), exact.min(limit));
            }
        }
    }

    #[test]
    fn large_card_scores_preserve_local_density_and_do_not_resample_on_subpixel_motion() {
        let origin = Point { x: Coordinate::Integer(1 << 54), y: Coordinate::Integer(0) };
        let count = 4096 * 64;
        // Some capture segments are empty in the rectangle, others full or
        // quarter/half/three-quarter occupied. Neighboring blocks are not interchangeable.
        let samples = (0..count).map(|i| {
            let segment = i / 64;
            let x = if i % 64 < [0, 48, 16, 64, 32][segment % 5] { 0 } else { 64 };
            Sample {
                source_index: i,
                segment_id: segment as u32,
                point: Point { x: Coordinate::Integer((1 << 54) + x), ..origin },
            }
        });
        let mut geometry = GeometryStore::new(64);
        geometry.replace_from(0, samples, 1).unwrap();
        let index = HitIndex::prepare(geometry.blocks(), None);
        let expected = index.count_in_rect(origin, [0.0; 4], usize::MAX);
        for edge in [0.0, 0.03125, 0.75, 63.999] {
            let rect = [-edge, edge, -1.0, 1.0];
            assert_eq!(index.card_occupancy(origin, rect, usize::MAX), expected);
            assert_eq!(index.card_occupancy(origin, rect, expected - 1), expected - 1);
        }
    }

    #[test]
    fn manual_focus_time_bounds_match_exact_windows_for_ordered_and_unordered_large_coordinates() {
        let origin = Point {
            x: Coordinate::Integer(1_i64 << 54),
            y: Coordinate::Integer(-(1_i64 << 54)),
        };
        for unordered in [false, true] {
            let samples = (0..1025)
                .map(|i| Sample {
                    source_index: i,
                    segment_id: 1,
                    point: Point {
                        x: Coordinate::Integer(
                            (1_i64 << 54)
                                + if unordered {
                                    (i * 37 % 1025) as i64
                                } else {
                                    i as i64
                                },
                        ),
                        y: Coordinate::Integer(-(1_i64 << 54) + (i * 73 % 113) as i64),
                    },
                })
                .collect::<Vec<_>>();
            let mut geometry = GeometryStore::new(257);
            geometry.replace_from(0, samples.iter().copied(), 1).unwrap();
            let index = HitIndex::prepare(geometry.blocks(), None);
            for (start, width) in [
                (-50, 25),
                (0, 0),
                (300, 0),
                (300, 31),
                (1000, 200),
                (2000, 50),
            ] {
                let start_coordinate = Coordinate::Integer((1_i64 << 54) + start);
                let mut expected = None;
                for sample in &samples {
                    if (0.0..=width as f64).contains(&sample.point.x.relative_to(start_coordinate))
                    {
                        let x = sample.point.x.relative_to(origin.x);
                        let y = sample.point.y.relative_to(origin.y);
                        merge_bounds(&mut expected, [x, x, y, y]);
                    }
                }
                assert_eq!(
                    index.time_bounds(origin, Some((start_coordinate, width as f64))),
                    expected
                );
            }
            assert!(index.time_bounds(origin, None).is_some());
        }
    }
}
