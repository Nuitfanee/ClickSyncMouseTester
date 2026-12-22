//! Persisted chart choices are independent of mouse count and live monitor presets.
use super::{METRICS, supports_histogram};
use clicksync_chart::Metric;
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChartLayoutMode {
    Single,
    DualStacked,
    #[default]
    Trajectory,
}

impl ChartLayoutMode {
    pub const ALL: [Self; 3] = [Self::Single, Self::DualStacked, Self::Trajectory];

    pub fn label(self, english: bool) -> &'static str {
        match (self, english) {
            (Self::Single, false) => "单图",
            (Self::Single, true) => "Single",
            (Self::DualStacked, false) => "上下双图",
            (Self::DualStacked, true) => "Stacked",
            (Self::Trajectory, false) => "轨迹总览",
            (Self::Trajectory, true) => "Trajectory overview",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct PlotSpec {
    pub metric: usize,
    pub histogram: bool,
}

impl PlotSpec {
    pub const XY_COUNTS: Self = Self::ordinary(17);
    pub const INTERVAL: Self = Self::ordinary(5);
    pub const POLLING_RATE: Self = Self::ordinary(8);
    pub const TRAJECTORY: Self = Self::ordinary(11);

    pub const fn ordinary(metric: usize) -> Self {
        Self {
            metric,
            histogram: false,
        }
    }

    pub fn valid(self) -> bool {
        self.metric < METRICS.len() && (!self.histogram || supports_histogram(self.metric))
    }

    pub fn supports_focus(self) -> bool {
        METRICS
            .get(self.metric)
            .is_some_and(|&(metric, _, _)| supports_focus(metric, self.histogram))
    }

    pub(crate) fn prefers_global_detail(self) -> bool {
        !self.histogram
            && matches!(
                METRICS[self.metric].0,
                Metric::Frequency
                    | Metric::IntervalTrend
                    | Metric::CountTrend(_)
                    | Metric::Cumulative(_)
                    | Metric::PathLength
                    | Metric::Velocity(_)
                    | Metric::VelocityMagnitude
                    | Metric::PathSpeed
            )
    }
}

pub(crate) fn supports_focus(metric: Metric, histogram: bool) -> bool {
    !histogram && metric != Metric::Trajectory
}

impl<'de> Deserialize<'de> for PlotSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Stored {
            metric: usize,
            #[serde(default)]
            histogram: bool,
        }
        let value = Stored::deserialize(deserializer)?;
        let spec = Self {
            metric: value.metric,
            histogram: value.histogram,
        };
        if spec.valid() {
            Ok(spec)
        } else {
            Err(serde::de::Error::custom("unsupported chart specification"))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PerformanceLayout {
    pub mode: ChartLayoutMode,
    pub single: PlotSpec,
    pub upper: PlotSpec,
    pub lower: PlotSpec,
    pub split_ratio: f64,
}

impl Default for PerformanceLayout {
    fn default() -> Self {
        Self {
            mode: ChartLayoutMode::Trajectory,
            single: PlotSpec::XY_COUNTS,
            upper: PlotSpec::XY_COUNTS,
            lower: PlotSpec::INTERVAL,
            split_ratio: 0.5,
        }
    }
}

impl PerformanceLayout {
    pub fn validate(&mut self) {
        if !self.single.valid() {
            self.single = PlotSpec::XY_COUNTS;
        }
        if !self.upper.valid() {
            self.upper = PlotSpec::XY_COUNTS;
        }
        if !self.lower.valid() {
            self.lower = PlotSpec::INTERVAL;
        }
        if !valid_ratio(self.split_ratio) {
            self.split_ratio = 0.5;
        }
    }
}

pub fn valid_ratio(ratio: f64) -> bool {
    ratio.is_finite() && ratio > 0.0 && ratio < 1.0
}

impl<'de> Deserialize<'de> for PerformanceLayout {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Recover each field independently; corrupt chart preferences must not
        // erase a valid language, theme, DPI, or the other pane's selection.
        let value = serde_json::Value::deserialize(deserializer)?;
        let mut layout = Self::default();
        if let Some(mode) = value.get("mode") {
            layout.mode = serde_json::from_value(mode.clone()).unwrap_or_default();
        }
        for (name, field) in [
            ("single", &mut layout.single),
            ("upper", &mut layout.upper),
            ("lower", &mut layout.lower),
        ] {
            if let Some(value) = value.get(name)
                && let Ok(spec) = serde_json::from_value(value.clone())
            {
                *field = spec;
            }
        }
        if let Some(ratio) = value.get("split_ratio").and_then(|value| value.as_f64())
            && valid_ratio(ratio)
        {
            layout.split_ratio = ratio;
        }
        Ok(layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::Settings;

    #[test]
    fn missing_and_corrupt_layout_fields_preserve_independent_preferences() {
        let settings: Settings = serde_json::from_str(
            r#"{"english":true,"dark":false,"cpi":1600,"performance_b_cpi":3200,
                "performance_layout":{"mode":"unknown","single":{"metric":11,"histogram":true},
                    "upper":{"metric":5,"histogram":true},
                    "lower":{"metric":18,"histogram":false},"split_ratio":0}}"#,
        )
        .unwrap();
        assert!(settings.english && !settings.dark);
        assert_eq!((settings.cpi, settings.performance_b_cpi), (1600, 3200));
        let layout = settings.performance_layout;
        assert_eq!(layout.mode, ChartLayoutMode::Trajectory);
        assert_eq!(layout.single, PlotSpec::XY_COUNTS);
        assert_eq!(
            layout.upper,
            PlotSpec {
                metric: 5,
                histogram: true
            }
        );
        assert_eq!(layout.lower, PlotSpec::ordinary(18));
        assert_eq!(layout.split_ratio, 0.5);
        let old: Settings = serde_json::from_str(r#"{"cpi":1200}"#).unwrap();
        assert_eq!(old.performance_layout, PerformanceLayout::default());
    }

    #[test]
    fn layout_roundtrip_keeps_same_metric_panes_and_independent_mode_choices() {
        let settings = Settings {
            performance_layout: PerformanceLayout {
                mode: ChartLayoutMode::DualStacked,
                single: PlotSpec {
                    metric: 7,
                    histogram: true,
                },
                upper: PlotSpec::XY_COUNTS,
                lower: PlotSpec::XY_COUNTS,
                split_ratio: 0.7,
            },
            ..Default::default()
        };
        let loaded: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(settings.performance_layout, loaded.performance_layout);
        for metric in 0..METRICS.len() {
            for histogram in [false, true] {
                let spec = PlotSpec { metric, histogram };
                let roundtrip =
                    serde_json::from_value::<PlotSpec>(serde_json::to_value(spec).unwrap());
                assert_eq!(roundtrip.is_ok(), spec.valid());
            }
        }
        for ratio in [f64::NAN, f64::INFINITY, -1.0, 0.0, 1.0, 2.0] {
            let mut layout = PerformanceLayout {
                split_ratio: ratio,
                ..Default::default()
            };
            layout.validate();
            assert_eq!(layout.split_ratio, 0.5);
        }
    }
}
