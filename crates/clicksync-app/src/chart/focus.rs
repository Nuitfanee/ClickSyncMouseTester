use super::{ChartResult, ValueBand, bounds, padded_axis, shifted};
use clicksync_chart::{Coordinate, Metric, gpu::Viewport};

const WINDOW_MS: f64 = 1000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TimeWindow {
    pub start: Coordinate,
    pub width: f64,
}

impl From<Viewport> for TimeWindow {
    fn from(viewport: Viewport) -> Self {
        Self {
            start: viewport.origin.x,
            width: viewport.width,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct FocusViewport {
    pub viewport: Viewport,
    pub has_data: bool,
}

impl ChartResult {
    #[cfg(any(test, feature = "ui-restoration-probe"))]
    pub(crate) fn focus_workspace_viewport(&self, device_key: u32) -> Result<Viewport, String> {
        let window = self.focus_time_window(device_key, None)?;
        Ok(self.focus_window_viewport(device_key, window)?.viewport)
    }

    pub(crate) fn focus_time_window(
        &self,
        device_key: u32,
        current: Option<Viewport>,
    ) -> Result<TimeWindow, String> {
        let full = self.full_workspace_viewport(device_key)?;
        let mut extent: Option<[f64; 2]> = None;
        for dataset in &self.datasets {
            if let Some(bounds) = dataset.hit_index.time_bounds(full.origin, None) {
                extent = Some(extent.map_or([bounds[0], bounds[1]], |[left, right]| {
                    [left.min(bounds[0]), right.max(bounds[1])]
                }));
            }
        }
        let Some([mut left, mut right]) = extent else {
            return Ok(full.into());
        };
        if let Some((start, end)) = self.request.analysis.as_ref().and_then(|a| a.range) {
            left = left.max(Coordinate::Scalar(start).relative_to(full.origin.x));
            right = right.min(Coordinate::Scalar(end).relative_to(full.origin.x));
        }
        let span = right - left;
        if span <= 0.0 {
            return Ok(full.into());
        }
        let mut width = WINDOW_MS.min(span);
        let center = if let Some(current) = current {
            width = width.min(current.width);
            let start = current.origin.x.relative_to(full.origin.x);
            let visible_left = start.max(left);
            let visible_right = (start + current.width).min(right);
            if visible_left <= visible_right {
                visible_left + (visible_right - visible_left) * 0.5
            } else {
                start + current.width * 0.5
            }
        } else {
            left + span * 0.5
        };
        // width <= span, so the last valid start cannot precede left. For a
        // full-span window, cancellation in right - width can round below left
        // (for example 500.0463 - 500.0 < 0.0463) and make clamp panic.
        let last_start = (right - width).max(left);
        let offset = (center - width * 0.5).clamp(left, last_start);
        let start = shifted(full.origin.x, offset);
        let remainder = offset - start.relative_to(full.origin.x);
        // Normal session times can sit between ticks (for example a half-ms
        // midpoint). Keep that center and the user's exact zoom width. Huge tick
        // origins stay in the integer domain so adjacent samples retain precision.
        let start = match start {
            Coordinate::Time { ticks, .. } if ticks < (1_u64 << 52) && remainder != 0.0 => {
                Coordinate::Scalar(start.value() + remainder)
            }
            _ => start,
        };
        // For huge tick origins, cover the right edge after quantizing the start.
        width = width.max(offset + width - start.relative_to(full.origin.x));
        Ok(TimeWindow { start, width })
    }

    pub(crate) fn focus_window_viewport(
        &self,
        device_key: u32,
        window: TimeWindow,
    ) -> Result<FocusViewport, String> {
        let mut viewport = self.full_workspace_viewport(device_key)?;
        if !self.request.supports_focus() {
            return Ok(FocusViewport {
                viewport,
                has_data: self.datasets.iter().any(|d| !d.geometry.is_empty()),
            });
        }
        viewport.origin.x = window.start;
        viewport.width = window.width;
        let window = Some((window.start, window.width));
        let bands = self.datasets.iter().filter_map(|dataset| {
            // A successful bounded estimate already proves that the window has
            // samples. Query exact extrema only for sparse/unsampled windows.
            bounds::value_band(&dataset.geometry, window, |index| {
                dataset.hit_index.is_x_ordered(index)
            })
            .or_else(|| {
                let extent = dataset.hit_index.time_bounds(dataset.plot_origin, window)?;
                Some(ValueBand {
                    origin: dataset.plot_origin.y,
                    quantiles: [
                        extent[2],
                        extent[2] + (extent[3] - extent[2]) * 0.5,
                        extent[3],
                    ],
                })
            })
        });
        let axis = value_axis(self.request.parameters.metric, viewport.origin.y, bands);
        if let Some(axis) = axis {
            (viewport.origin.y, viewport.height) = axis;
        }
        Ok(FocusViewport {
            viewport,
            has_data: axis.is_some(),
        })
    }
}

pub(super) fn value_axis(
    metric: Metric,
    origin: Coordinate,
    bands: impl IntoIterator<Item = ValueBand>,
) -> Option<(Coordinate, f64)> {
    let nonnegative = matches!(
        metric,
        Metric::Interval
            | Metric::IntervalTrend
            | Metric::RawFrequency
            | Metric::Frequency
            | Metric::DeltaMagnitude
            | Metric::PathLength
            | Metric::VelocityMagnitude
            | Metric::PathSpeed
    );
    let floor = match metric {
        Metric::Interval | Metric::IntervalTrend => 0.002,
        Metric::Velocity(_) | Metric::VelocityMagnitude | Metric::PathSpeed => 0.01,
        _ => 2.0,
    };
    let mut band: Option<[f64; 2]> = None;
    for values in bands {
        let [low, median, high] = values.quantiles;
        let offset = values.origin.relative_to(origin);
        let magnitude = if matches!(metric, Metric::Interval | Metric::IntervalTrend) {
            (values.origin.value() + median).abs() * 0.2
        } else {
            0.0
        };
        let padding = (high - low).max(magnitude).max(floor) * 0.15;
        let low = if nonnegative {
            (offset + low - padding).max(Coordinate::Scalar(0.0).relative_to(origin))
        } else {
            offset + low - padding
        };
        let high = offset + high + padding;
        band = Some(band.map_or([low, high], |old| [old[0].min(low), old[1].max(high)]));
    }
    band.map(|[low, high]| padded_axis(origin, low, high, high - low, 0.0))
}
