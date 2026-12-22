use clicksync_chart::{Coordinate, Point};
use clicksync_core::SessionSnapshot;

#[derive(Clone, Copy)]
pub(crate) struct Endpoint {
    pub source_index: usize,
    segment: Segment,
}

#[derive(Clone, Copy)]
struct Segment {
    previous_xy: [i64; 2],
    xy: [i64; 2],
}

impl Endpoint {
    pub(crate) fn point(self) -> Point {
        point(self.segment.xy)
    }

    pub(crate) fn previous_point(self) -> Point {
        point(self.segment.previous_xy)
    }
}

fn point([x, y]: [i64; 2]) -> Point {
    Point { x: Coordinate::Integer(x), y: Coordinate::Integer(y) }
}

type Extent = [[i64; 2]; 2];
const EMPTY: Extent = [[i64::MAX; 2], [i64::MIN; 2]];
const LEAF: usize = 32;

impl Segment {
    fn extent(self) -> Extent {
        [
            [self.xy[0].min(self.previous_xy[0]), self.xy[1].min(self.previous_xy[1])],
            [self.xy[0].max(self.previous_xy[0]), self.xy[1].max(self.previous_xy[1])],
        ]
    }
}

fn include(a: &mut Extent, b: Extent) {
    for axis in 0..2 {
        a[0][axis] = a[0][axis].min(b[0][axis]);
        a[1][axis] = a[1][axis].max(b[1][axis]);
    }
}

/// Reports stay in capture order for numbered marks. A Morton-ordered permutation
/// and segment bounding boxes prune drawing and picking without sorting a copy of the geometry.
#[derive(Default)]
pub(crate) struct SpatialIndex {
    source_indices: Vec<usize>,
    segments: Vec<Segment>,
    order: Vec<usize>,
    boxes: Vec<Extent>,
    // A leaf bit retains the first copy of a directed segment in Morton order.
    // A zero subtree has no distinct segments left to draw.
    paint_mask: Vec<u32>,
}

impl SpatialIndex {
    pub(super) fn build(
        source_indices: Vec<usize>,
        snapshot: &SessionSnapshot,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        let mut segments = Vec::new();
        segments
            .try_reserve_exact(source_indices.len())
            .map_err(|e| e.to_string())?;
        for chunk in source_indices.chunks(1024) {
            if cancelled() {
                return Err("gap index cancelled".into());
            }
            segments.extend(chunk.iter().map(|&source_index| {
                let previous = snapshot.event_at(source_index - 1).expect("adjacent gap report");
                let event = snapshot.event_at(source_index).expect("gap from this prefix");
                Segment {
                    previous_xy: [previous.session_cumulative_x, previous.session_cumulative_y],
                    xy: [event.session_cumulative_x, event.session_cumulative_y],
                }
            }));
        }
        let mut index = Self::from_segments(source_indices, segments, cancelled)?;
        index.prepare_distinct_segments(cancelled)?;
        Ok(index)
    }

    fn from_segments(
        source_indices: Vec<usize>,
        segments: Vec<Segment>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        if segments.is_empty() {
            return Ok(Self::default());
        }
        let mut order = Vec::new();
        order.try_reserve_exact(segments.len()).map_err(|e| e.to_string())?;
        for start in (0..segments.len()).step_by(1024) {
            if cancelled() { return Err("gap index cancelled".into()); }
            order.extend(start..(start + 1024).min(segments.len()));
        }
        // Compare the most significant differing bit of the two coordinates.
        // Break exact XY ties in original report order.
        clicksync_chart::analysis::statistics::sort_cancellable_by(
            &mut order,
            |&a, &b| {
                let (first, second) = (segments[a].xy, segments[b].xy);
                let x = (first[0] ^ second[0]).leading_zeros();
                let y = (first[1] ^ second[1]).leading_zeros();
                let axis = usize::from(y < x);
                first[axis].cmp(&second[axis]).then(a.cmp(&b))
            },
            cancelled,
        )
        .map_err(|e| e.to_string())?;
        let base = segments.len().div_ceil(LEAF).next_power_of_two();
        let mut boxes = Vec::new();
        boxes
            .try_reserve_exact(2 * base)
            .map_err(|e| e.to_string())?;
        boxes.resize(2 * base, EMPTY);
        for (index, chunk) in order.chunks(LEAF).enumerate() {
            if index.is_multiple_of(32) && cancelled() {
                return Err("gap index cancelled".into());
            }
            for &segment in chunk {
                include(&mut boxes[base + index], segments[segment].extent());
            }
        }
        for index in (1..base).rev() {
            if index.is_multiple_of(1024) && cancelled() {
                return Err("gap index cancelled".into());
            }
            let mut extent = boxes[2 * index];
            include(&mut extent, boxes[2 * index + 1]);
            boxes[index] = extent;
        }
        Ok(Self { source_indices, segments, order, boxes, paint_mask: Vec::new() })
    }

    /// Equal endpoints are adjacent in Morton order. Each distinct incoming start
    /// in such a run contributes a separate visible step.
    fn prepare_distinct_segments(&mut self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        use std::collections::HashSet;

        const { assert!(LEAF == u32::BITS as usize) };
        let base = self.boxes.len() / 2;
        let mut mask = Vec::<u32>::new();
        let mut first: Option<Segment> = None;
        let mut second_start = None;
        let mut other_starts = HashSet::new();
        for (at, &item) in self.order.iter().enumerate() {
            if at.is_multiple_of(1024) && cancelled() {
                return Err("gap index cancelled".into());
            }
            let segment = self.segments[item];
            let Some(first) = first.filter(|first| first.xy == segment.xy) else {
                first = Some(segment);
                second_start = None;
                if !other_starts.is_empty() {
                    other_starts = HashSet::new();
                }
                continue;
            };
            if segment.previous_xy != first.previous_xy && second_start != Some(segment.previous_xy) {
                if second_start.is_none() {
                    second_start = Some(segment.previous_xy);
                    continue;
                }
                if !other_starts.contains(&segment.previous_xy) {
                    other_starts.try_reserve(1).map_err(|error| error.to_string())?;
                    other_starts.insert(segment.previous_xy);
                    continue;
                }
            }
            // Allocate no retained draw index at all when all strokes are distinct.
            if mask.is_empty() {
                mask.try_reserve_exact(self.boxes.len()).map_err(|error| error.to_string())?;
                mask.resize(self.boxes.len(), 0);
            }
            mask[base + at / LEAF] |= 1 << (at % LEAF);
        }
        if !mask.is_empty() {
            for (i, chunk) in self.order.chunks(LEAF).enumerate() {
                if i.is_multiple_of(1024) && cancelled() {
                    return Err("gap index cancelled".into());
                }
                mask[base + i] = !mask[base + i] & (u32::MAX >> (LEAF - chunk.len()));
            }
            for i in (1..base).rev() {
                if i.is_multiple_of(1024) && cancelled() {
                    return Err("gap index cancelled".into());
                }
                mask[i] = mask[2 * i] | mask[2 * i + 1];
            }
        }
        self.paint_mask = mask;
        Ok(())
    }

    pub(super) fn retained_bytes(&self) -> usize {
        (self.source_indices.capacity() + self.order.capacity()) * size_of::<usize>()
            + self.segments.capacity() * size_of::<Segment>()
            + self.boxes.capacity() * size_of::<Extent>()
            + self.paint_mask.capacity() * size_of::<u32>()
    }

    pub(super) fn source_indices(&self) -> &[usize] {
        &self.source_indices
    }

    fn endpoint(&self, item: usize) -> Endpoint {
        Endpoint { source_index: self.source_indices[item], segment: self.segments[item] }
    }

    fn first_distinct_in(&self, mut node: usize, mut start: usize, mut span: usize) -> usize {
        while span > LEAF {
            span /= 2;
            node *= 2;
            if self.paint_mask[node] == 0 {
                node += 1;
                start += span;
            }
        }
        start + self.paint_mask[node].trailing_zeros() as usize
    }

    /// Visit every segment whose bounds intersect the query, including coincident stationary waits.
    pub(crate) fn visit_reports(
        &self,
        origin: Point,
        range: [[f64; 2]; 2],
        visit: impl FnMut(Endpoint),
    ) -> usize {
        self.visit_with::<false>(origin, range, None, visit)
    }

    /// Visit one representative of each visible directed segment and subpixel cluster.
    pub(crate) fn visit_distinct_segments(
        &self,
        origin: Point,
        range: [[f64; 2]; 2],
        tolerance: [f64; 2],
        visit: impl FnMut(Endpoint),
    ) -> usize {
        if self.paint_mask.is_empty() {
            self.visit_with::<false>(origin, range, Some(tolerance), visit)
        } else {
            self.visit_with::<true>(origin, range, Some(tolerance), visit)
        }
    }

    fn visit_with<const MASKED: bool>(
        &self,
        origin: Point,
        range: [[f64; 2]; 2],
        tolerance: Option<[f64; 2]>,
        mut visit: impl FnMut(Endpoint),
    ) -> usize {
        if self.segments.is_empty() {
            return 0;
        }
        self.visit_node::<MASKED>(
            1,
            0,
            self.boxes.len() / 2 * LEAF,
            &|xy| {
                [
                    Coordinate::Integer(xy[0]).relative_to(origin.x),
                    Coordinate::Integer(xy[1]).relative_to(origin.y),
                ]
            },
            &range,
            tolerance.as_ref(),
            &mut visit,
        )
    }

    fn visit_node<const MASKED: bool>(
        &self,
        node: usize,
        start: usize,
        span: usize,
        relative: &impl Fn([i64; 2]) -> [f64; 2],
        range: &[[f64; 2]; 2],
        tolerance: Option<&[f64; 2]>,
        visit: &mut impl FnMut(Endpoint),
    ) -> usize {
        if start >= self.order.len() {
            return 0;
        }
        if MASKED && self.paint_mask[node] == 0 {
            return 1;
        }
        let end = (start + span).min(self.order.len());
        let [low, high] = self.boxes[node].map(relative);
        if (0..2).any(|axis| high[axis] < range[0][axis] || low[axis] > range[1][axis]) {
            return 1;
        }
        if tolerance.is_some_and(|tolerance| {
            (0..2).all(|axis| {
                low[axis] >= range[0][axis]
                    && high[axis] <= range[1][axis]
                    && high[axis] - low[axis] <= tolerance[axis]
            })
        }) {
            let at = if MASKED { self.first_distinct_in(node, start, span) } else { start };
            visit(self.endpoint(self.order[at]));
            return 1;
        }
        if span == LEAF {
            let mut item_in_range = |item: usize| {
                let [low, high] = self.segments[item].extent().map(relative);
                if (0..2).all(|axis| high[axis] >= range[0][axis] && low[axis] <= range[1][axis]) {
                    visit(self.endpoint(item));
                }
            };
            if MASKED {
                let mut bits = self.paint_mask[node];
                while bits != 0 {
                    item_in_range(self.order[start + bits.trailing_zeros() as usize]);
                    bits &= bits - 1;
                }
            } else {
                for &item in &self.order[start..end] {
                    item_in_range(item);
                }
            }
            return 1;
        }
        let half = span / 2;
        1 + self.visit_node::<MASKED>(node * 2, start, half, relative, range, tolerance, visit)
            + self.visit_node::<MASKED>(
                node * 2 + 1,
                start + half,
                half,
                relative,
                range,
                tolerance,
                visit,
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_gaps_prune_the_view_and_keep_report_identity_above_float_precision() {
        let origin = Point {
            x: Coordinate::Integer(1 << 56),
            y: Coordinate::Integer(-40),
        };
        let segments = (0..32768)
            .map(|i| Segment {
                previous_xy: [(1_i64 << 56) + i as i64, -40 - i as i64],
                xy: [(1_i64 << 56) + i as i64, -40 - i as i64],
            })
            .collect();
        let index = SpatialIndex::from_segments((100..32868).collect(), segments, &|| false).unwrap();
        let mut hits = Vec::new();
        let visited = index.visit_reports(origin, [[200.0, -203.0], [201.0, -200.0]], |p| {
            hits.push(p.source_index)
        });
        hits.sort_unstable();
        assert_eq!(hits, [300, 301]);
        assert!(visited < 64, "{visited} boxes visited");
        let repeated = vec![Segment { previous_xy: [4, -9], xy: [4, -9] }; 2048];
        let index = SpatialIndex::from_segments((0..2048).collect(), repeated, &|| false).unwrap();
        let origin = point([4, -9]);
        let range = [[-1.0; 2], [1.0; 2]];
        let mut hits = Vec::new();
        assert_eq!(
            index.visit_distinct_segments(origin, range, [0.0; 2], |point| hits.push(point.source_index)),
            1
        );
        assert_eq!(hits, [0]);
        hits.clear();
        index.visit_reports(origin, range, |point| hits.push(point.source_index));
        assert_eq!(hits, index.source_indices());
    }

    #[test]
    fn trajectory_gap_segment_survives_clipping_at_both_ends() {
        let x = 1_i64 << 56;
        let segments = vec![
            Segment { previous_xy: [x - 50, 4], xy: [x + 50, 4] },
            Segment { previous_xy: [x - 50, 30], xy: [x + 50, 30] },
        ];
        let index = SpatialIndex::from_segments(vec![3, 15], segments, &|| false).unwrap();
        let mut hits = Vec::new();
        index.visit_reports(point([x, 0]), [[-2.0, 3.0], [2.0, 5.0]], |hit| {
            hits.push(hit.source_index);
            assert_eq!(hit.previous_point(), point([x - 50, 4]));
            assert_eq!(hit.point(), point([x + 50, 4]));
        });
        assert_eq!(hits, [3]);
        assert_eq!(index.source_indices(), [3, 15]);
    }

    #[test]
    fn distinct_segments_prune_repeats_without_changing_raw_report_queries() {
        let x = 1_i64 << 56;
        let n = 30_019;
        let mut segments: Vec<_> = (0..n).map(|i| Segment {
            previous_xy: [x + [0, -15, 3, 18, 7][i % 5], 0],
            xy: [x + 100, 0],
        }).collect();
        let reversed = Segment { previous_xy: [x + 100, 0], xy: [x, 0] };
        let stationary = Segment { previous_xy: [x + 100, 0], xy: [x + 100, 0] };
        segments.extend([reversed, stationary]);
        let mut index = SpatialIndex::from_segments((0..segments.len()).collect(), segments, &|| false).unwrap();
        let bytes = index.retained_bytes();
        index.prepare_distinct_segments(&|| false).unwrap();
        assert_eq!(index.retained_bytes(), bytes + index.paint_mask.capacity() * size_of::<u32>());
        let origin = point([x, 0]);
        let range = [[-20.0, -1.0], [110.0, 1.0]];
        let mut raw = Vec::new();
        index.visit_reports(origin, range, |gap| raw.push(gap.source_index));
        raw.sort_unstable();
        assert_eq!(raw, index.source_indices());
        assert_eq!(raw.len(), n + 2);

        let mut drawn = Vec::new();
        let visited = index.visit_distinct_segments(origin, range, [0.5; 2], |gap| drawn.push(gap.source_index));
        drawn.sort_unstable();
        assert_eq!(drawn, [0, 1, 2, 3, 4, n, n + 1]);
        assert!(visited < 64, "scanned {visited} nodes for seven distinct steps");
        drawn.clear();
        index.visit_distinct_segments(origin, [[24.0, -1.0], [29.0, 1.0]], [0.5; 2], |gap| {
            drawn.push(gap.source_index)
        });
        drawn.sort_unstable();
        assert_eq!(drawn, [0, 1, 2, 3, 4, n], "off-screen ends still contribute crossing lines");
    }

}
