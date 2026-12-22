use super::Work;
use crate::{
    geometry::Sample,
    input::{HistogramLayout, HistogramPolicy, HistogramScale, HistogramSpec, Metric},
};

pub(crate) mod adaptive;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HistogramBin {
    pub minimum: f64,
    pub maximum: f64,
    pub value: f64,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    pub layout: Option<HistogramLayout>,
    pub layout_version: u64,
    pub counts: Vec<usize>,
    pub valid_samples: usize,
    pub scale: HistogramScale,
    pub extent: Option<[f64; 2]>,
    extrema_counts: [usize; 2],
    legacy_full_range: bool,
}

#[derive(Default)]
pub struct HistogramData {
    pub bins: Vec<HistogramBin>,
    pub layout: Option<HistogramLayout>,
    pub extent: Option<[f64; 2]>,
}

impl Histogram {
    pub fn from_values(
        values: impl Iterator<Item = f64>,
        layout: HistogramLayout,
        scale: HistogramScale,
    ) -> Result<Self, crate::ChartError> {
        Self::from_spec(
            values,
            layout,
            HistogramSpec {
                policy: HistogramPolicy::Fixed(layout),
                scale,
            },
        )
    }

    pub(crate) fn from_spec(
        values: impl Iterator<Item = f64>,
        layout: HistogramLayout,
        spec: HistogramSpec,
    ) -> Result<Self, crate::ChartError> {
        if !layout.is_valid() {
            return Err(crate::ChartError::InvalidParameters);
        }
        let mut histogram = Self {
            layout: Some(layout),
            layout_version: 1,
            counts: vec![0; layout.bins],
            legacy_full_range: matches!(spec.policy, HistogramPolicy::Automatic),
            ..Self::new(spec.scale)
        };
        for value in values.filter(|v| v.is_finite()) {
            let index = histogram.index(layout, value);
            histogram.counts[index] += 1;
            histogram.valid_samples += 1;
            histogram.observe(value);
        }
        Ok(histogram)
    }
    pub fn new(scale: HistogramScale) -> Self {
        Self {
            layout: None,
            layout_version: 0,
            counts: Vec::new(),
            valid_samples: 0,
            scale,
            extent: None,
            extrema_counts: [0; 2],
            legacy_full_range: false,
        }
    }

    fn index(&self, layout: HistogramLayout, value: f64) -> usize {
        if self.legacy_full_range {
            layout.arithmetic_index(value)
        } else {
            layout.index(value)
        }
    }

    pub fn data(&self) -> HistogramData {
        HistogramData {
            bins: self.bins(),
            layout: self.layout,
            extent: self.extent,
        }
    }

    fn observe(&mut self, value: f64) {
        let bounds = self.extent.get_or_insert([value, value]);
        if value < bounds[0] {
            bounds[0] = value;
            self.extrema_counts[0] = 0;
        }
        if value > bounds[1] {
            bounds[1] = value;
            self.extrema_counts[1] = 0;
        }
        self.extrema_counts[0] += usize::from(value == bounds[0]);
        self.extrema_counts[1] += usize::from(value == bounds[1]);
    }

    pub fn bins(&self) -> Vec<HistogramBin> {
        let Some(layout) = self.layout.filter(|_| self.valid_samples > 0) else {
            return Vec::new();
        };
        self.counts
            .iter()
            .enumerate()
            .map(|(i, &count)| HistogramBin {
                minimum: layout.edge(i),
                maximum: layout.edge(i + 1),
                value: if self.scale == HistogramScale::Percent {
                    count as f64 * 100.0 / self.valid_samples as f64
                } else {
                    count as f64
                },
                count,
            })
            .collect()
    }

    pub(crate) fn update(
        &mut self,
        spec: HistogramSpec,
        metric: Metric,
        output: &[Sample],
        removed: &[f64],
        added: &[f64],
        work: &mut Work,
    ) -> bool {
        let layout = match spec.policy {
            HistogramPolicy::Fixed(layout) => Some(layout),
            HistogramPolicy::Automatic => {
                let values: Vec<_> = output
                    .iter()
                    .map(|s| metric.histogram_value(s.point.y.value()))
                    .filter(|v| v.is_finite())
                    .collect();
                work.automatic_samples_sorted += values.len();
                resolve_layout(&values, matches!(metric, Metric::Count(_)))
            }
            HistogramPolicy::Adaptive => {
                work.automatic_samples_sorted += output.len();
                adaptive::layout(
                    metric,
                    [output
                        .iter()
                        .map(|s| metric.histogram_value(s.point.y.value()))],
                )
            }
        };
        let legacy = matches!(spec.policy, HistogramPolicy::Automatic);
        let changed =
            layout != self.layout || (layout.is_some() && legacy != self.legacy_full_range);
        self.legacy_full_range = legacy;
        if changed {
            self.layout_version += 1;
            self.layout = layout;
            self.counts = layout.map_or_else(Vec::new, |l| vec![0; l.bins]);
            self.valid_samples = 0;
            self.extent = None;
            self.extrema_counts = [0; 2];
            for value in output
                .iter()
                .map(|s| metric.histogram_value(s.point.y.value()))
            {
                self.add(value, work);
            }
        } else if let Some(layout) = self.layout {
            for &value in removed.iter().filter(|v| v.is_finite()) {
                let index = self.index(layout, value);
                self.counts[index] -= 1;
                self.valid_samples -= 1;
                if let Some(bounds) = self.extent {
                    self.extrema_counts[0] -= usize::from(value == bounds[0]);
                    self.extrema_counts[1] -= usize::from(value == bounds[1]);
                }
                work.histogram_rebins += 1;
            }
            for &value in added {
                self.add(value, work);
            }
            // Revisions can remove the last occurrence of an extremum. Ordinary
            // appends and repeated boundary values keep the incremental fast path.
            if self.extrema_counts.contains(&0) {
                self.extent = None;
                self.extrema_counts = [0; 2];
                for value in output
                    .iter()
                    .map(|s| metric.histogram_value(s.point.y.value()))
                    .filter(|v| v.is_finite())
                {
                    self.observe(value);
                }
            }
        }
        changed && !matches!(spec.policy, HistogramPolicy::Fixed(_))
    }

    fn add(&mut self, value: f64, work: &mut Work) {
        if let Some(layout) = self.layout
            && value.is_finite()
        {
            let index = self.index(layout, value);
            self.counts[index] += 1;
            self.valid_samples += 1;
            work.histogram_rebins += 1;
            self.observe(value);
        }
    }
}

/// Layout and interpolation are ported from the legacy histogram policy.
pub fn resolve_layout(samples: &[f64], integer_counts: bool) -> Option<HistogramLayout> {
    let mut sorted: Vec<_> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    let minimum = *sorted.iter().min_by(|a, b| a.total_cmp(b)).unwrap();
    let maximum = *sorted.iter().max_by(|a, b| a.total_cmp(b)).unwrap();
    if integer_counts {
        let minimum = minimum.round() as i32;
        let maximum = maximum.round() as i32;
        if minimum == i32::MAX || maximum == i32::MIN {
            return None;
        }
        let span = maximum as i64 - minimum as i64 + 1;
        if span <= 96 {
            return Some(HistogramLayout {
                minimum: minimum as f64 - 0.5,
                maximum: maximum as f64 + 0.5,
                width: 1.0,
                bins: span as usize,
            });
        }
        let width = (span as f64 / 96.0).ceil().max(1.0);
        let bins = (span as f64 / width).ceil() as usize;
        return Some(HistogramLayout {
            minimum: minimum as f64,
            maximum: minimum as f64 + bins as f64 * width,
            width,
            bins,
        });
    }
    let mut minimum = minimum;
    let mut maximum = maximum;
    if minimum == maximum {
        let padding = 1.0_f64.max(minimum.abs() * 0.1);
        minimum -= padding;
        maximum += padding;
    }
    let iqr = (percentile(&mut sorted, 0.75) - percentile(&mut sorted, 0.25)).max(0.0);
    let range = maximum - minimum;
    let width = if iqr > 0.0 && sorted.len() > 1 {
        2.0 * iqr / (sorted.len() as f64).powf(1.0 / 3.0)
    } else {
        0.0
    };
    let bins = (if width > 0.0 {
        (range / width).ceil()
    } else {
        (sorted.len() as f64).sqrt().ceil()
    })
    .clamp(8.0, 96.0) as usize;
    Some(HistogramLayout {
        minimum,
        maximum,
        width: range / bins as f64,
        bins,
    })
    .filter(|l| l.is_valid())
}

fn percentile(sorted: &mut [f64], fraction: f64) -> f64 {
    let position = fraction.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    let (_, value, tail) = sorted.select_nth_unstable_by(lower, f64::total_cmp);
    let low = *value;
    if lower == upper {
        low
    } else {
        let high = *tail.iter().min_by(|a, b| a.total_cmp(b)).unwrap();
        low + (high - low) * (position - lower as f64)
    }
}
