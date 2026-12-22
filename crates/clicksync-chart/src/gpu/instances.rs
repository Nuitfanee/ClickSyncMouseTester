use super::Instance;
use std::{
    ops::{Deref, Range},
    sync::Arc,
};

const VISIBILITY_PAGE: usize = 256;

/// Immutable draw payload with validation computed by its producing CPU worker.
/// Replacing a payload recomputes validity; cloning or presenting it never scans it again.
#[derive(Clone, Debug)]
pub struct PreparedInstances {
    values: Arc<Vec<Instance>>,
    valid: bool,
    bounds: [f32; 4],
    pages: Arc<Vec<[f32; 4]>>,
    stems: usize,
    stem_x: [f32; 2],
    stem_alpha_override: Option<f32>,
    allocation: Option<Arc<clicksync_core::BudgetReservation>>,
}

impl From<Vec<Instance>> for PreparedInstances {
    fn from(values: Vec<Instance>) -> Self {
        let mut bounds = [
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        let mut valid = true;
        let mut stems = 0;
        let mut stem_x = [f32::INFINITY, f32::NEG_INFINITY];
        let pages: Vec<_> = values
            .chunks(VISIBILITY_PAGE)
            .map(|values| {
                let mut page = [
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                ];
                for i in values {
                    valid &= i.kind <= 5
                        && i.a.iter().chain(&i.b).all(|v| v.is_finite())
                        && (i.kind != 5 || i.b[0] >= 1.0);
                    if i.kind == 3 {
                        stems += 1;
                        stem_x[0] = stem_x[0].min(i.b[0]);
                        stem_x[1] = stem_x[1].max(i.b[0]);
                    }
                    for p in [i.a, if i.kind == 5 { i.a } else { i.b }] {
                        page[0] = page[0].min(p[0]);
                        page[1] = page[1].max(p[0]);
                        page[2] = page[2].min(p[1]);
                        page[3] = page[3].max(p[1]);
                    }
                }
                bounds[0] = bounds[0].min(page[0]);
                bounds[1] = bounds[1].max(page[1]);
                bounds[2] = bounds[2].min(page[2]);
                bounds[3] = bounds[3].max(page[3]);
                page
            })
            .collect();
        Self {
            // Keep ownership of the produced Vec; Vec -> Arc<[T]> copies its entire payload.
            values: Arc::new(values),
            valid,
            bounds,
            pages: Arc::new(pages),
            stems,
            stem_x,
            stem_alpha_override: None,
            allocation: None,
        }
    }
}

impl Deref for PreparedInstances {
    type Target = [Instance];

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

impl PreparedInstances {
    /// Reserve bounded payloads before allocation. Clones share both arrays and lease.
    pub fn try_build(
        capacity: usize,
        budget: Option<&Arc<clicksync_core::SharedByteBudget>>,
        fill: impl FnOnce(&mut Vec<Instance>),
    ) -> Result<Self, super::GpuError> {
        let bytes = capacity
            .checked_mul(std::mem::size_of::<Instance>())
            .and_then(|n| n.checked_add(capacity.div_ceil(VISIBILITY_PAGE) * 16 + 128))
            .ok_or(super::GpuError::InvalidScene)?;
        let allocation = budget
            .map(|budget| budget.try_reserve(bytes).map(Arc::new))
            .transpose()
            .map_err(|error| super::GpuError::Budget(error.to_string()))?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(capacity)
            .map_err(|error| super::GpuError::Budget(error.to_string()))?;
        fill(&mut values);
        if values.len() > capacity {
            return Err(super::GpuError::InvalidScene);
        }
        let mut result = Self::from(values);
        result.allocation = allocation;
        Ok(result)
    }

    /// Normalize auxiliary ink by average reports per physical pixel. Metadata
    /// is collected with payload validation; zooming never rescans instances.
    pub fn stem_alpha(&self, spec: &super::RenderSpec) -> f32 {
        if let Some(alpha) = self.stem_alpha_override {
            return alpha;
        }
        if self.stems <= 1 {
            return 0.16;
        }
        let span = f64::from(self.stem_x[1]) - f64::from(self.stem_x[0]);
        let pixels = (span / spec.viewport.width * f64::from(spec.width)).max(1.0);
        (0.16 / (self.stems as f64 / pixels).max(1.0)) as f32
    }
    /// A viewport-specific display reduction must not increase auxiliary ink
    /// merely because its representative stem count became smaller.
    pub fn with_stem_alpha(mut self, alpha: f32) -> Self {
        self.valid &= alpha.is_finite() && (0.0..=1.0).contains(&alpha);
        self.stem_alpha_override = Some(alpha);
        self
    }

    pub(super) fn is_valid(&self) -> bool {
        self.valid
    }

    pub fn intersects(&self, origin: super::super::Point, spec: &super::RenderSpec) -> bool {
        Self::bounds_intersect(self.bounds, origin, spec)
    }

    /// Whether the complete payload was inside this reduction viewport. A
    /// translation-only redraw can then reuse its world-anchored pixel buckets;
    /// no newly visible source vertices were excluded by the original build.
    pub fn contained(&self, origin: super::super::Point, spec: &super::RenderSpec) -> bool {
        if self.is_empty() {
            return true;
        }
        let x = origin.x.relative_to(spec.viewport.origin.x);
        let y = origin.y.relative_to(spec.viewport.origin.y);
        x + f64::from(self.bounds[0]) >= 0.0
            && x + f64::from(self.bounds[1]) <= spec.viewport.width
            && y + f64::from(self.bounds[2]) >= 0.0
            && y + f64::from(self.bounds[3]) <= spec.viewport.height
    }

    fn bounds_intersect(
        bounds: [f32; 4],
        origin: super::super::Point,
        spec: &super::RenderSpec,
    ) -> bool {
        let x = origin.x.relative_to(spec.viewport.origin.x);
        let y = origin.y.relative_to(spec.viewport.origin.y);
        let margin = f64::from(spec.radius.max(spec.line_width) + 1.0);
        let mx = margin * spec.viewport.width / f64::from(spec.width);
        let my = margin * spec.viewport.height / f64::from(spec.height);
        x + f64::from(bounds[1]) >= -mx
            && x + f64::from(bounds[0]) <= spec.viewport.width + mx
            && y + f64::from(bounds[3]) >= -my
            && y + f64::from(bounds[2]) <= spec.viewport.height + my
    }

    /// Conservative page bounds preserve primitive order, connectors and alpha blending.
    /// Built once with the immutable payload, never by scanning instances on the UI thread.
    pub fn visible_range(
        &self,
        from: usize,
        origin: super::super::Point,
        spec: &super::RenderSpec,
    ) -> Option<Range<usize>> {
        if from >= self.len() {
            return None;
        }
        let mut first = from / VISIBILITY_PAGE;
        while first < self.pages.len() && !Self::bounds_intersect(self.pages[first], origin, spec) {
            first += 1;
        }
        if first == self.pages.len() {
            return None;
        }
        let mut end = first + 1;
        while end < self.pages.len() && Self::bounds_intersect(self.pages[end], origin, spec) {
            end += 1;
        }
        Some(from.max(first * VISIBILITY_PAGE)..(end * VISIBILITY_PAGE).min(self.len()))
    }

    pub fn shares_storage_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.values, &other.values)
    }

    /// Conservative page count; this never scans the individual source vertices.
    pub fn visible_count(&self, origin: super::super::Point, spec: &super::RenderSpec) -> usize {
        self.pages
            .iter()
            .enumerate()
            .filter(|(_, page)| Self::bounds_intersect(**page, origin, spec))
            .map(|(index, _)| (self.len() - index * VISIBILITY_PAGE).min(VISIBILITY_PAGE))
            .sum()
    }

    pub fn pixel_span(&self, spec: &super::RenderSpec) -> f64 {
        ((f64::from(self.bounds[1]) - f64::from(self.bounds[0])) / spec.viewport.width
            * f64::from(spec.width))
        .min(f64::from(spec.width))
        .max(0.0)
    }

    /// Owned payload capacity, excluding allocator/Arc headers.
    pub fn cached_payload_bytes(&self) -> usize {
        self.values.capacity() * std::mem::size_of::<Instance>()
            + self.pages.len() * std::mem::size_of::<[f32; 4]>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Coordinate, Point,
        gpu::{RenderSpec, Viewport},
    };

    fn spec() -> RenderSpec {
        RenderSpec::new(
            Viewport {
                origin: Point {
                    x: Coordinate::Integer(1_i64 << 54),
                    y: Coordinate::Integer(1_i64 << 54),
                },
                width: 64.0,
                height: 64.0,
            },
            64,
            64,
            1,
        )
    }

    #[test]
    fn density_payload_is_not_a_coordinate_and_cannot_expand_visibility() {
        let density: PreparedInstances = vec![Instance {
            a: [2.0, 3.0],
            b: [1_000_000.0, 0.0],
            kind: 5,
        }]
        .into();
        assert!(density.is_valid());
        assert_eq!(density.bounds, [2.0, 2.0, 3.0, 3.0]);
        assert_eq!(density.visible_count(spec().viewport.origin, &spec()), 1);
        let invalid: PreparedInstances = vec![Instance {
            a: [0.0, 0.0],
            b: [0.0, 0.0],
            kind: 5,
        }]
        .into();
        assert!(!invalid.is_valid());
    }

    #[test]
    fn stem_ink_follows_screen_density_and_restores_sparse_report_visibility() {
        let mut spec = spec();
        let dense: PreparedInstances = (0..=640)
            .map(|index| Instance::stem([index as f32 / 10.0, 0.0], [index as f32 / 10.0, 10.0]))
            .collect::<Vec<_>>()
            .into();
        let faded = dense.stem_alpha(&spec);
        assert!(faded > 0.0 && faded < 0.16);
        assert!((f64::from(faded) * 641.0 / 64.0 - 0.16).abs() < 1e-7);
        spec.viewport.width = 1.0;
        assert_eq!(dense.stem_alpha(&spec), 0.16);
        let sparse: PreparedInstances = vec![
            Instance::stem([0.0, 0.0], [0.0, 10.0]),
            Instance::stem([64.0, 0.0], [64.0, 10.0]),
        ]
        .into();
        assert_eq!(sparse.stem_alpha(&spec), 0.16);
        let repeated: PreparedInstances = vec![Instance::stem([0.0, 0.0], [0.0, 10.0]); 100].into();
        assert!(repeated.stem_alpha(&spec).is_finite());
        assert_eq!(repeated.len(), 100);
    }

    #[test]
    fn preparation_keeps_vector_storage_and_accounts_for_capacity_and_pages() {
        let mut values = Vec::with_capacity(1024);
        values.resize(513, Instance::point(1.0, 2.0));
        let pointer = values.as_ptr();
        let prepared: PreparedInstances = values.into();
        assert_eq!(pointer, prepared.as_ptr());
        assert_eq!(
            prepared.cached_payload_bytes(),
            1024 * std::mem::size_of::<Instance>() + 3 * std::mem::size_of::<[f32; 4]>()
        );
        assert!(prepared.shares_storage_with(&prepared.clone()));
    }

    #[test]
    fn visibility_keeps_crossing_segments_stems_rectangles_and_pixel_margins_in_order() {
        let spec = spec();
        let mut values = vec![Instance::point(-1000.0, -1000.0); 256 * 5 + 7];
        values[256] = Instance::line([-100.0, 24.0], [100.0, 24.0]);
        values[257] = Instance::connector([-100.0, 24.0], [100.0, 24.0]);
        values[512] = Instance::stem([24.0, -100.0], [24.0, 100.0]);
        values[1024] = Instance::bar([-100.0, -100.0], [100.0, 100.0]);
        values[1280] = Instance::point(-1.0, 24.0);
        let values: PreparedInstances = values.into();
        let mut from = 0;
        let mut ranges = Vec::new();
        while let Some(range) = values.visible_range(from, spec.viewport.origin, &spec) {
            from = range.end;
            ranges.push(range);
        }
        assert_eq!(ranges, [256..768, 1024..1287]);
        assert!(values.is_valid());
        assert!(
            values
                .visible_range(values.len(), spec.viewport.origin, &spec)
                .is_none()
        );
        assert!(
            values
                .visible_range(768, spec.viewport.origin, &spec)
                .unwrap()
                .contains(&1280)
        );
        assert!(values.shares_storage_with(&values.clone()));
    }

    #[test]
    fn page_visibility_is_conservative_for_every_primitive_even_with_nonmonotonic_x() {
        let spec = spec();
        let values: PreparedInstances = (0..4097)
            .map(|i| {
                let a = [(i % 107) as f32 - 25.0, (i % 97) as f32 - 20.0];
                let b = [(i % 193) as f32 - 90.0, (i % 173) as f32 - 85.0];
                Instance { a, b, kind: i % 5 }
            })
            .collect::<Vec<_>>()
            .into();
        let mut from = 0;
        let mut drawn = vec![false; values.len()];
        while let Some(range) = values.visible_range(from, spec.viewport.origin, &spec) {
            drawn[range.clone()].fill(true);
            from = range.end;
        }
        for (i, value) in values.iter().enumerate() {
            let bounds = [
                value.a[0].min(value.b[0]),
                value.a[0].max(value.b[0]),
                value.a[1].min(value.b[1]),
                value.a[1].max(value.b[1]),
            ];
            if PreparedInstances::bounds_intersect(bounds, spec.viewport.origin, &spec) {
                assert!(drawn[i], "visible primitive {i} was culled");
            }
        }
    }
}
