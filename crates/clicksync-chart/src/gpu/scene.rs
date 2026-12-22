use super::PreparedInstances;
use crate::{ChartEngine, ChartState, Coordinate, DataVersion, Point};
use serde::Serialize;
use std::{fmt, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlotKind {
    Points,
    Lines,
    Trajectory,
    Stems,
    Histogram,
}

/// Horizontal data-space edges of one device's bar within a shared bin.
pub fn histogram_bar_bounds(
    bin: crate::analysis::histogram::HistogramBin,
    dataset: usize,
    datasets: usize,
) -> [f64; 2] {
    if datasets <= 1 {
        return [bin.minimum, bin.maximum];
    }
    let width = bin.maximum - bin.minimum;
    let inset = width * 0.08;
    let slot = (width - 2.0 * inset) / datasets as f64;
    [dataset, dataset + 1].map(|i| bin.minimum + inset + i as f64 * slot)
}

/// Rust/HLSL layout is independent of the authoritative event layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub a: [f32; 2],
    pub b: [f32; 2],
    /// 0=disk, 1=segment, 2=rectangle, 3=stem, 4=connector,
    /// 5=display-only density disk (a=real position, b.x=represented count).
    pub kind: u32,
}

impl Instance {
    pub fn point(x: f32, y: f32) -> Self {
        Self {
            a: [x, y],
            b: [x, y],
            kind: 0,
        }
    }
    pub fn line(a: [f32; 2], b: [f32; 2]) -> Self {
        Self { a, b, kind: 1 }
    }
    pub fn stem(a: [f32; 2], b: [f32; 2]) -> Self {
        Self { a, b, kind: 3 }
    }
    pub fn connector(a: [f32; 2], b: [f32; 2]) -> Self {
        Self { a, b, kind: 4 }
    }
    pub fn bar(a: [f32; 2], b: [f32; 2]) -> Self {
        Self { a, b, kind: 2 }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct BlockKey {
    pub dataset: u64,
    pub generation: u64,
    pub parameters: u64,
    pub kind: u32,
    pub id: usize,
}

#[derive(Clone, Debug)]
pub struct PreparedBlock {
    pub key: BlockKey,
    pub content_version: u64,
    pub origin: Point,
    pub instances: PreparedInstances,
}

impl PreparedBlock {
    /// Prepare one immutable exact block. Callers can yield between blocks;
    /// the complete-scene API below continues to return only complete scenes.
    pub fn from_geometry(
        block: &crate::GeometryBlock,
        state: &ChartState,
        kind: PlotKind,
        previous: Option<&Arc<Self>>,
    ) -> Result<Arc<Self>, GpuError> {
        if kind == PlotKind::Histogram { return Err(GpuError::InvalidScene); }
        let version = state.data_version.ok_or(GpuError::InvalidScene)?;
        let key = BlockKey { dataset: version.dataset.0, generation: version.generation,
            parameters: state.parameter_version, kind: kind as u32, id: block.id };
        if let Some(old) = previous && old.key == key
            && old.content_version == block.content_version && old.origin == block.origin {
            return Ok(old.clone());
        }
        let local = |point: Point| [point.x.relative_to(block.origin.x) as f32,
            point.y.relative_to(block.origin.y) as f32];
        let instances = PreparedInstances::try_build(block.samples.len(),
            block.allocation.as_ref().map(|lease| lease.budget()), |instances| match kind {
                PlotKind::Points | PlotKind::Trajectory => instances.extend(block.samples.iter().map(|s| {
                    let p = local(s.point); Instance::point(p[0], p[1])
                })),
                PlotKind::Lines => instances.extend(block.segments().map(|(a,b)| Instance::line(local(a.point), local(b.point)))),
                PlotKind::Stems => instances.extend(block.samples.iter().map(|s| {
                    let p = local(s.point); Instance::stem([p[0], -block.origin.y.value() as f32], p)
                })),
                PlotKind::Histogram => unreachable!(),
            })?;
        Ok(Arc::new(Self { key, content_version: block.content_version, origin: block.origin, instances }))
    }
}

#[derive(Clone, Debug)]
pub struct PreparedScene {
    pub state: ChartState,
    pub blocks: Vec<Arc<PreparedBlock>>,
}

impl PreparedScene {
    pub fn comparison_histograms(
        metric: crate::Metric,
        spec: crate::HistogramSpec,
        datasets: &[(crate::ChartState, Vec<Arc<crate::GeometryBlock>>)],
    ) -> Result<Vec<(Self, crate::analysis::histogram::HistogramData)>, GpuError> {
        use crate::analysis::histogram::{Histogram, HistogramData, adaptive, resolve_layout};
        let groups = || datasets.iter().map(|(_, blocks)| {
            blocks.iter().flat_map(|block| &block.samples)
                .map(|sample| metric.histogram_value(sample.point.y.value()))
        });
        let layout = match spec.policy {
            crate::HistogramPolicy::Fixed(layout) => Some(layout),
            crate::HistogramPolicy::Automatic => {
                let values: Vec<_> = groups().flatten().collect();
                resolve_layout(&values, matches!(metric, crate::Metric::Count(_)))
            }
            crate::HistogramPolicy::Adaptive => adaptive::layout(metric, groups()),
        };
        datasets
            .iter()
            .enumerate()
            .map(|(index, (state, blocks))| {
                let mut scene = Self {
                    state: state.clone(),
                    blocks: Vec::new(),
                };
                let Some(layout) = layout else {
                    return Ok((scene, HistogramData::default()));
                };
                let data = Histogram::from_spec(
                    blocks
                        .iter()
                        .flat_map(|b| &b.samples)
                        .map(|s| metric.histogram_value(s.point.y.value())),
                    layout,
                    spec,
                )
                .map_err(|_| GpuError::InvalidScene)?
                .data();
                let instances = data.bins
                    .iter()
                    .map(|bin| {
                        let [left, right] = histogram_bar_bounds(*bin, index, datasets.len());
                        Instance::bar(
                            [(left - layout.minimum) as f32, 0.0],
                            [(right - layout.minimum) as f32, bin.value as f32],
                        )
                    })
                    .collect::<Vec<_>>();
                let version = state.data_version.ok_or(GpuError::InvalidScene)?;
                scene.blocks.push(Arc::new(PreparedBlock {
                    key: BlockKey {
                        dataset: version.dataset.0,
                        generation: version.generation,
                        parameters: state.parameter_version,
                        kind: PlotKind::Histogram as u32,
                        id: 0,
                    },
                    content_version: state.content_version,
                    origin: Point {
                        x: Coordinate::Scalar(layout.minimum),
                        y: Coordinate::Scalar(0.0),
                    },
                    instances: instances.into(),
                }));
                scene.validate()?;
                Ok((scene, data))
            })
            .collect()
    }

    /// Runs on the CPU worker. Window/context access is unnecessary.
    pub fn from_engine(engine: &ChartEngine, kind: PlotKind) -> Result<Self, GpuError> {
        Self::from_engine_reusing(engine, kind, None)
    }

    pub fn from_engine_reusing(
        engine: &ChartEngine,
        kind: PlotKind,
        previous: Option<&Self>,
    ) -> Result<Self, GpuError> {
        let state = engine.state().clone();
        let version = state.data_version.ok_or(GpuError::InvalidScene)?;
        let key = |id| BlockKey {
            dataset: version.dataset.0,
            generation: version.generation,
            parameters: state.parameter_version,
            kind: kind as u32,
            id,
        };
        let mut blocks = Vec::new();
        if kind == PlotKind::Histogram {
            if let Some(histogram) = engine.histogram() {
                let bins = histogram.bins();
                if let Some(first) = bins.first() {
                    let origin = Point {
                        x: Coordinate::Scalar(first.minimum),
                        y: Coordinate::Scalar(0.0),
                    };
                    let instances = bins
                        .iter()
                        .map(|bin| {
                            Instance::bar(
                                [(bin.minimum - first.minimum) as f32, 0.0],
                                [(bin.maximum - first.minimum) as f32, bin.value as f32],
                            )
                        })
                        .collect::<Vec<_>>();
                    blocks.push(Arc::new(PreparedBlock {
                        key: key(0),
                        content_version: state.content_version,
                        origin,
                        instances: instances.into(),
                    }));
                }
            }
        } else {
            for block in engine.geometry().blocks() {
                blocks.push(PreparedBlock::from_geometry(block, &state, kind,
                    previous.and_then(|scene| scene.blocks.get(block.id)))?);
            }
        }
        let scene = Self { state, blocks };
        scene.validate()?;
        Ok(scene)
    }

    pub fn validate(&self) -> Result<(), GpuError> {
        let version = self.state.data_version.ok_or(GpuError::InvalidScene)?;
        if self.state.published_end > self.state.processed_end
            || self.state.processed_end > version.end
            || self.blocks.iter().any(|b| {
                b.key.dataset != version.dataset.0
                    || b.key.generation != version.generation
                    || b.key.parameters != self.state.parameter_version
                    || !b.origin.x.value().is_finite()
                    || !b.origin.y.value().is_finite()
                    || !b.instances.is_valid()
            })
        {
            return Err(GpuError::InvalidScene);
        }
        Ok(())
    }

    pub fn instance_count(&self) -> usize {
        self.blocks.iter().map(|b| b.instances.len()).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    /// Subtraction happens in the original integer/tick domain.
    pub origin: Point,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenderSpec {
    pub viewport: Viewport,
    /// Larger Y values move down the plot, as in mouse movement coordinates.
    pub y_down: bool,
    pub width: u32,
    pub height: u32,
    pub clip: [u32; 4],
    pub color: [f32; 4],
    /// Theme-aware auxiliary ink, used only by workspace style 1.
    pub auxiliary_color: [f32; 3],
    pub radius: f32,
    pub line_width: f32,
    pub style_version: u64,
    pub request_id: u64,
    pub device_epoch: u64,
}

impl RenderSpec {
    pub fn new(viewport: Viewport, width: u32, height: u32, device_epoch: u64) -> Self {
        Self {
            viewport,
            y_down: false,
            width,
            height,
            clip: [0, 0, width, height],
            color: [0.05, 0.4, 0.9, 1.0],
            auxiliary_color: [0.55, 0.55, 0.58],
            radius: 3.0,
            line_width: 2.0,
            style_version: 0,
            request_id: 0,
            device_epoch,
        }
    }

    /// Convert a normalized Y fraction between data and screen coordinates.
    pub fn y_fraction(&self, fraction: f64) -> f64 {
        if self.y_down {
            fraction
        } else {
            1.0 - fraction
        }
    }

    pub fn validate(&self) -> Result<(), GpuError> {
        let v = self.viewport;
        if self.width == 0
            || self.height == 0
            || !v.width.is_finite()
            || v.width <= 0.0
            || !v.height.is_finite()
            || v.height <= 0.0
            || !v.origin.x.value().is_finite()
            || !v.origin.y.value().is_finite()
            || self.clip[0] >= self.clip[2]
            || self.clip[1] >= self.clip[3]
            || self.clip[2] > self.width
            || self.clip[3] > self.height
            || self
                .color
                .iter()
                .chain(self.auxiliary_color.iter())
                .any(|x| !x.is_finite() || !(0.0..=1.0).contains(x))
            || !self.radius.is_finite()
            || self.radius <= 0.0
            || !self.line_width.is_finite()
            || self.line_width <= 0.0
        {
            return Err(GpuError::InvalidScene);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ResourceLimits {
    pub resident_bytes: usize,
    pub resident_blocks: usize,
    pub upload_slots: usize,
    pub instances_per_upload: usize,
    pub draws_per_tick: usize,
    pub layer_slots: usize,
    /// Total across all allocated layer textures, including leased old sizes.
    pub layer_bytes: usize,
    pub readback_bytes: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            resident_bytes: 64 * 1024 * 1024,
            resident_blocks: 1024,
            upload_slots: 2,
            instances_per_upload: 8192,
            draws_per_tick: 8,
            layer_slots: 3,
            layer_bytes: 128 * 1024 * 1024,
            readback_bytes: 32 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct ResourceReport {
    pub resident_misses: u64,
    pub resident_evictions: u64,
    pub resident_revisions: u64,
    pub resident_bytes: usize,
    pub resident_blocks: usize,
    pub upload_bytes: usize,
    pub upload_slots: usize,
    pub busy_upload_slots: usize,
    pub layer_bytes: usize,
    pub layers: usize,
    pub readback_bytes: usize,
    pub peak_resident_bytes: usize,
    pub peak_layer_bytes: usize,
    pub peak_readback_bytes: usize,
    pub uploaded_bytes: u64,
    pub reused_blocks: u64,
    pub partial_uploads: u64,
    pub draw_calls: u64,
    pub drawn_instances: u64,
    pub culled_instances: u64,
    pub scene_validation_blocks: u64,
    pub pressure_returns: u64,
    pub completed_layers: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GpuError {
    InvalidScene,
    ResourceBusy,
    /// Cannot make forward progress at this size while retaining the displayed layer.
    LayerCapacity,
    WrongEpoch,
    WrongThread,
    WrongDevice,
    Device(String),
    Budget(String),
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Budget(message) => write!(f, "chart budget: {message}"),
            _ => write!(f, "{self:?}"),
        }
    }
}
impl std::error::Error for GpuError {}

impl From<crate::ChartError> for GpuError {
    fn from(error: crate::ChartError) -> Self {
        match error {
            crate::ChartError::BudgetExceeded | crate::ChartError::AllocationFailed => {
                Self::Budget(error.to_string())
            }
            _ => Self::InvalidScene,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LayerVersion {
    pub data: DataVersion,
    pub processed_end: usize,
    pub published_end: usize,
    pub content_version: u64,
    pub parameter_version: u64,
    pub finished: bool,
    pub spec: RenderSpec,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_groups_are_centered_and_stay_inside_their_class() {
        let bin = crate::analysis::histogram::HistogramBin {
            minimum: -0.5, maximum: 0.5, count: 4, value: 25.0,
        };
        assert_eq!(histogram_bar_bounds(bin, 0, 1), [-0.5, 0.5]);
        for devices in [2, 3] {
            let mut last = bin.minimum;
            for i in 0..devices {
                let [left, right] = histogram_bar_bounds(bin, i, devices);
                assert!(last <= left && left < right && right < bin.maximum);
                let mirrored = histogram_bar_bounds(bin, devices - 1 - i, devices);
                assert!((left + mirrored[1]).abs() < 1e-12);
                last = right;
            }
        }
    }
}
