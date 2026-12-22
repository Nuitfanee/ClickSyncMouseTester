//! One current axis layout per view; data-only publications reuse ticks and shaped labels.
use super::*;
use crate::chart::labels::{HistogramTails, Tick, Unit};
use clicksync_chart::{Coordinate, analysis::histogram::HistogramBin, gpu::PlotKind};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Spec {
    pub viewport: Viewport,
    pub plot: Bounds<Pixels>,
    pub outer_right: Pixels,
    pub units: [Unit; 2],
    pub kind: PlotKind,
    pub tails: HistogramTails,
    pub interval_ms: Option<f64>,
    pub y_down: bool,
    pub trajectory: bool,
    pub workspace: bool,
    pub dark: bool,
    pub scale_factor: f32,
}

impl Spec {
    fn histogram_ticks<'a>(&self, bins: &'a [HistogramBin]) -> &'a [HistogramBin] {
        if self.kind == PlotKind::Histogram
            && self.units[0] == Unit::Count
            && !bins.is_empty()
            && bins.len() <= 32
            && bins.iter().all(|bin| bin.maximum - bin.minimum <= 1.0)
            && (bins[0].maximum - bins[0].minimum) / self.viewport.width
                * f64::from(f32::from(self.plot.size.width))
                >= 36.0
        {
            bins
        } else {
            &[]
        }
    }
}

#[derive(Default)]
pub(super) struct Cache {
    gutter: Option<(GutterKey, f32)>,
    layout: Option<Layout>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct GutterKey {
    unit: Unit,
    origin: Coordinate,
    span: f64,
    height: f32,
}

struct Label {
    line: gpui::ShapedLine,
    position: Point<Pixels>,
}

struct Layout {
    spec: Spec,
    bin_edges: Option<([f64; 3], usize)>,
    tail_bands: Vec<([f64; 2], HistogramTails)>,
    x_ticks: Vec<Tick>,
    y_ticks: Vec<Tick>,
    minor_grid: [Vec<f64>; 2],
    labels: Vec<Label>,
}

fn grid_identity(bins: &[HistogramBin]) -> Option<([f64; 3], usize)> {
    let first = bins.first()?;
    Some((
        [first.minimum, first.maximum, bins.last()?.maximum],
        bins.len(),
    ))
}

impl Cache {
    pub fn gutter(&mut self, unit: Unit, viewport: Viewport, height: f32) -> f32 {
        let key = GutterKey {
            unit,
            origin: viewport.origin.y,
            span: viewport.height,
            height,
        };
        if let Some((previous, width)) = self.gutter
            && previous == key
        {
            return width;
        }
        let width = unit
            .vertical_ticks(viewport.origin.y, viewport.height, height)
            .iter()
            .filter(|tick| tick.major)
            .map(|tick| unit.axis_label(tick.value, viewport.height).len())
            .max()
            .unwrap_or(4) as f32
            * 7.0
            + 10.0;
        self.gutter = Some((key, width));
        width
    }

    pub fn paint(&mut self, spec: Spec, bins: &[HistogramBin], window: &mut Window, cx: &mut App) {
        if self
            .layout
            .as_ref()
            .is_none_or(|layout| !layout.matches(spec, bins))
        {
            self.layout = Some(Layout::new(spec, bins, window));
        }
        self.layout.as_ref().unwrap().paint(window, cx);
    }
}

impl Layout {
    fn matches(&self, spec: Spec, bins: &[HistogramBin]) -> bool {
        self.spec == spec && self.bin_edges == grid_identity(bins)
    }

    fn new(spec: Spec, bins: &[HistogramBin], window: &Window) -> Self {
        let Spec {
            viewport,
            plot,
            units,
            kind,
            ..
        } = spec;
        let mut x_ticks = units[0].ticks(
            viewport.origin.x,
            viewport.width,
            f32::from(plot.size.width),
        );
        let integer_ticks = spec.histogram_ticks(bins);
        if !integer_ticks.is_empty() {
            x_ticks = integer_ticks
                .iter()
                .filter_map(|bin| {
                    let value = Coordinate::Scalar((bin.minimum + bin.maximum) * 0.5);
                    let fraction = value.relative_to(viewport.origin.x) / viewport.width;
                    (0.0..=1.0).contains(&fraction).then_some(Tick {
                        fraction,
                        value,
                        major: true,
                    })
                })
                .collect();
        }
        // An open end represents the whole tail. No linear tick belongs in that slot.
        if let (Some(first), Some(last)) = (bins.first(), bins.last()) {
            x_ticks.retain(|tick| {
                (!spec.tails.lower || tick.value.value() >= first.maximum)
                    && (!spec.tails.upper || tick.value.value() < last.minimum)
            });
        }
        let x_minor_grid = minor_grid(&x_ticks, units[0], f32::from(plot.size.width), spec);
        let mut labels = Vec::new();
        let mut tail_bands = Vec::new();
        let first = bins.first().map(|bin| (0, bin));
        let last = bins
            .len()
            .checked_sub(1)
            .filter(|i| *i > 0)
            .map(|i| (i, &bins[i]));
        for (index, bin) in first.into_iter().chain(last) {
            let tails = spec.tails.at(bins, *bin);
            if !tails.lower && !tails.upper {
                continue;
            }
            let edges = [bin.minimum, bin.maximum]
                .map(|x| (x - viewport.origin.x.value()) / viewport.width);
            tail_bands.push((edges, tails));
            if edges[1] <= 0.0 || edges[0] >= 1.0 {
                continue;
            }
            let middle = (edges[0].max(0.0) + edges[1].min(1.0)) * 0.5;
            let text = units[0].bin_label(*bin, index + 1 == bins.len(), tails);
            let line = shape_label(text, spec.workspace, spec.dark, window);
            let x = (plot.left() + plot.size.width * middle as f32 - line.width * 0.5)
                .clamp(plot.left(), (plot.right() - line.width).max(plot.left()));
            labels.push(Label {
                line,
                position: point(x, plot.bottom() + px(6.0)),
            });
        }
        if let [lower, upper] = &mut labels[..] {
            // When zoomed far out, the two tail slots can be only a few pixels apart.
            let gap = px(8.0);
            let next = lower.position.x + lower.line.width + gap;
            if next > upper.position.x {
                upper.position.x = next.min(plot.right() - upper.line.width);
                lower.position.x = (upper.position.x - gap - lower.line.width).max(plot.left());
            }
        }
        let reserved: Vec<_> = labels
            .iter()
            .map(|label| {
                (
                    label.position.x - px(6.0),
                    label.position.x + label.line.width + px(6.0),
                )
            })
            .collect();
        let mut label = |value: String, mut position: Point<Pixels>, align: f32| {
            let line = shape_label(value, spec.workspace, spec.dark, window);
            position.x -= line.width * align;
            labels.push(Label { line, position });
        };
        let mut last_label_right = plot.left() - px(6.0);
        for tick in x_ticks.iter().filter(|tick| tick.major) {
            let x = plot.origin.x + plot.size.width * tick.fraction as f32;
            let value = units[0].axis_label(tick.value, viewport.width);
            let half = px(value.len() as f32 * 3.5);
            let label_x = x.clamp(
                plot.left() + half,
                (plot.right() - half).max(plot.left() + half),
            );
            if label_x - half >= last_label_right
                && reserved
                    .iter()
                    .all(|&(left, right)| label_x + half <= left || label_x - half >= right)
                && (!spec.workspace
                    || kind == PlotKind::Histogram
                    || label_x + half < plot.right() - px(48.0))
            {
                last_label_right = label_x + half + px(8.0);
                label(value, point(label_x, plot.bottom() + px(6.0)), 0.5);
            }
        }
        let mut y_ticks = units[1].vertical_ticks(
            viewport.origin.y,
            viewport.height,
            f32::from(plot.size.height),
        );
        if kind == PlotKind::Histogram {
            y_ticks.retain(|tick| {
                tick.value.value() >= 0.0
                    && (units[1] != Unit::Percent || tick.value.value() <= 100.0)
            });
        }
        let y_minor_grid = minor_grid(&y_ticks, units[1], f32::from(plot.size.height), spec);
        let mut interval_reference = None;
        if let Some(interval) = spec.interval_ms {
            let scale = 10.0_f64.powf((2.0 - interval.log10().floor()).clamp(0.0, 9.0));
            let value = Coordinate::Scalar((interval * scale).round() / scale);
            let fraction = value.relative_to(viewport.origin.y) / viewport.height;
            if (0.0..=1.0).contains(&fraction) {
                interval_reference = Some(value);
                y_ticks.retain(|tick| {
                    !tick.major
                        || (tick.fraction - fraction).abs() * f64::from(f32::from(plot.size.height))
                            > 20.0
                });
                y_ticks.push(Tick {
                    fraction,
                    value,
                    major: true,
                });
            }
        }
        for tick in y_ticks.iter().filter(|tick| tick.major) {
            let fraction = if spec.y_down {
                tick.fraction
            } else {
                1.0 - tick.fraction
            };
            let y = plot.origin.y + plot.size.height * fraction as f32;
            let value = if interval_reference == Some(tick.value) {
                units[1].readout(tick.value)
            } else {
                let value = units[1].axis_label(tick.value, viewport.height);
                if units[1] == Unit::Percent {
                    format!("{value}%")
                } else {
                    value
                }
            };
            label(
                value,
                point(
                    plot.left() - px(8.0),
                    (y - px(8.0)).clamp(
                        plot.top() - px(4.0),
                        (plot.bottom() - px(12.0)).max(plot.top() - px(4.0)),
                    ),
                ),
                1.0,
            );
        }
        if spec.workspace {
            label(
                format!(
                    "{} {}",
                    if spec.trajectory {
                        "X"
                    } else if units[0] == Unit::Milliseconds && kind != PlotKind::Histogram {
                        "t"
                    } else {
                        ""
                    },
                    units[0].symbol()
                ),
                point(
                    if kind == PlotKind::Histogram {
                        spec.outer_right - px(2.0)
                    } else {
                        plot.right()
                    },
                    plot.bottom() + px(6.0),
                ),
                1.0,
            );
        }
        Self {
            spec,
            bin_edges: grid_identity(bins),
            tail_bands,
            x_ticks,
            y_ticks,
            minor_grid: [x_minor_grid, y_minor_grid],
            labels,
        }
    }

    fn paint(&self, window: &mut Window, cx: &mut App) {
        let spec = self.spec;
        let plot = spec.plot;
        let palette = crate::ui::design::Palette::for_theme(spec.dark);
        let background = if spec.workspace {
            palette.background
        } else {
            0xffffff
        };
        let grid = if spec.workspace {
            gpui::rgba((palette.hairline << 8) | 0x90)
        } else {
            rgb(0xe9edf3)
        };
        window.paint_quad(fill(plot, rgb(background)));
        let pixel = 1.0 / spec.scale_factor;
        for &(ends, tails) in &self.tail_bands {
            let from = ends[0].max(0.0);
            let to = ends[1].min(1.0);
            if from >= to {
                continue;
            }
            window.paint_quad(fill(
                Bounds::new(
                    point(plot.left() + plot.size.width * from as f32, plot.top()),
                    size(plot.size.width * (to - from) as f32, plot.size.height),
                ),
                gpui::rgba((palette.muted << 8) | 0x18),
            ));
            for edge in [
                tails.lower.then_some(ends[1]),
                tails.upper.then_some(ends[0]),
            ]
            .into_iter()
            .flatten()
            {
                if (0.0..=1.0).contains(&edge) {
                    window.paint_quad(fill(
                        grid_line(plot, true, edge, pixel, true),
                        gpui::rgba((palette.muted << 8) | 0x65),
                    ));
                }
            }
        }
        for (axis, (vertical, ticks)) in [(true, &self.x_ticks), (false, &self.y_ticks)]
            .into_iter()
            .enumerate()
        {
            let stroke = if spec.workspace {
                1.0 / spec.scale_factor
            } else {
                1.0
            };
            for &fraction in &self.minor_grid[axis] {
                let fraction = if vertical || spec.y_down {
                    fraction
                } else {
                    1.0 - fraction
                };
                window.paint_quad(fill(
                    grid_line(plot, vertical, fraction, stroke, spec.workspace),
                    gpui::rgba((palette.hairline << 8) | 0x38),
                ));
            }
            for tick in ticks.iter().filter(|tick| tick.major) {
                if spec.workspace && tick.value.value() == 0.0 {
                    continue;
                }
                let fraction = if vertical || spec.y_down {
                    tick.fraction
                } else {
                    1.0 - tick.fraction
                };
                let bounds = grid_line(plot, vertical, fraction, stroke, spec.workspace);
                window.paint_quad(fill(bounds, grid));
            }
            if spec.workspace {
                let (origin, span) = if vertical {
                    (spec.viewport.origin.x, spec.viewport.width)
                } else {
                    (spec.viewport.origin.y, spec.viewport.height)
                };
                let zero = Coordinate::Integer(0).relative_to(origin) / span;
                if (0.0..=1.0).contains(&zero)
                    && !(vertical
                        && self
                            .tail_bands
                            .iter()
                            .any(|(edges, _)| edges[0] <= zero && zero <= edges[1]))
                {
                    let fraction = if vertical || spec.y_down {
                        zero
                    } else {
                        1.0 - zero
                    };
                    window.paint_quad(fill(
                        grid_line(plot, vertical, fraction, stroke, true),
                        gpui::rgba(
                            (palette.muted << 8)
                                | if spec.kind == PlotKind::Histogram && vertical {
                                    0x92
                                } else {
                                    0x40
                                },
                        ),
                    ));
                }
            }
        }
        for label in &self.labels {
            if let Err(error) = label.line.paint(label.position, px(16.0), window, cx) {
                eprintln!("chart labels: {error}");
            }
        }
    }
}

fn minor_grid(ticks: &[Tick], unit: Unit, extent: f32, spec: Spec) -> Vec<f64> {
    if spec.kind == PlotKind::Histogram {
        return Vec::new();
    }
    let spacing = ticks
        .windows(2)
        .map(|pair| (pair[1].fraction - pair[0].fraction).abs() * f64::from(extent))
        .fold(f64::INFINITY, f64::min);
    if !spec.workspace || spacing >= 28.0 {
        return ticks
            .iter()
            .filter(|tick| !tick.major)
            .map(|tick| tick.fraction)
            .collect();
    }
    // Coarsen a crowded five-part grid to half steps, anchored to the same
    // nice values rather than to the viewport. Keep count grid values integral.
    let mut majors = ticks.iter().filter(|tick| tick.major);
    let Some((first, second)) = majors.next().zip(majors.next()) else {
        return Vec::new();
    };
    let step = second.fraction - first.fraction;
    let half = second.value.relative_to(first.value) * 0.5;
    if step * f64::from(extent) * 0.5 < 28.0 || (unit == Unit::Count && half.fract() != 0.0) {
        return Vec::new();
    }
    (0..=80)
        .map(|index| first.fraction + (f64::from(index) - 0.5) * step)
        .filter(|fraction| (0.0..=1.0).contains(fraction))
        .collect()
}

fn grid_line(
    plot: Bounds<Pixels>,
    vertical: bool,
    fraction: f64,
    stroke: f32,
    snap: bool,
) -> Bounds<Pixels> {
    let (start, extent) = if vertical {
        (plot.origin.x, plot.size.width)
    } else {
        (plot.origin.y, plot.size.height)
    };
    let mut position = start + extent * fraction as f32;
    if snap {
        position = px((f32::from(position) / stroke).round() * stroke)
            .clamp(start, (start + extent - px(stroke)).max(start));
    }
    if vertical {
        Bounds::new(
            point(position, plot.top()),
            size(px(stroke), plot.size.height),
        )
    } else {
        Bounds::new(
            point(plot.left(), position),
            size(plot.size.width, px(stroke)),
        )
    }
}

pub(super) fn shape_label(
    value: String,
    workspace: bool,
    dark: bool,
    window: &Window,
) -> gpui::ShapedLine {
    let run = TextRun {
        len: value.len(),
        font: crate::ui::design::ui_font(),
        color: rgb(if workspace {
            crate::ui::design::Palette::for_theme(dark).muted
        } else {
            0x526174
        })
        .into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(
        value.into(),
        px(if workspace { 12.0 } else { 11.0 }),
        &[run],
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minor_grid_coarsens_without_changing_nice_anchors_or_adding_fractional_counts() {
        let spec = spec();
        for origin in [0.0, 15.0] {
            let ticks = Unit::Milliseconds.ticks(Coordinate::Scalar(origin), 1000.0, 600.0);
            let values = minor_grid(&ticks, Unit::Milliseconds, 600.0, spec)
                .into_iter()
                .map(|fraction| origin + fraction * 1000.0)
                .collect::<Vec<_>>();
            assert_eq!(values.len(), 5);
            for (value, expected) in values.into_iter().zip([100.0, 300.0, 500.0, 700.0, 900.0]) {
                assert!((value - expected).abs() < 1e-9);
            }
        }
        let counts = Unit::Count.ticks(Coordinate::Integer(0), 25.0, 600.0);
        assert!(minor_grid(&counts, Unit::Count, 600.0, spec).is_empty());
        assert!(
            minor_grid(
                &counts,
                Unit::Count,
                600.0,
                Spec {
                    kind: PlotKind::Histogram,
                    ..spec
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn workspace_plot_and_grid_share_physical_pixels_at_fractional_dpi() {
        let bounds = Bounds::new(point(px(60.3), px(24.5)), size(px(800.3), px(400.6)));
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let plot = pixel_aligned_plot(bounds, scale);
            for (before, after) in [
                (bounds.size.width, plot.size.width),
                (bounds.size.height, plot.size.height),
            ] {
                // Native texture dimensions and pixel-budget accounting agree.
                assert!(
                    (f32::from(after) * scale - (f32::from(before) * scale).round()).abs() < 0.001
                );
            }
            for vertical in [false, true] {
                for fraction in [0.0, 0.137, 0.5, 1.0] {
                    let line = grid_line(plot, vertical, fraction, 1.0 / scale, true);
                    let (origin, width) = if vertical {
                        (line.origin.x, line.size.width)
                    } else {
                        (line.origin.y, line.size.height)
                    };
                    let physical = f32::from(origin) * scale;
                    assert!((physical - physical.round()).abs() < 0.001);
                    assert!((f32::from(width) * scale - 1.0).abs() < 0.001);
                    assert!(line.left() >= plot.left() && line.right() <= plot.right());
                    assert!(line.top() >= plot.top() && line.bottom() <= plot.bottom());
                }
            }
        }
    }

    #[test]
    fn auxiliary_ink_invalidates_the_surface_identity() {
        let first = RenderSpec::new(spec().viewport, 800, 400, 1);
        let mut second = first.clone();
        assert!(same_surface(&first, &second));
        second.auxiliary_color = [0.1, 0.2, 0.3];
        assert!(!same_surface(&first, &second));
    }

    fn spec() -> Spec {
        Spec {
            viewport: Viewport {
                origin: clicksync_chart::Point {
                    x: Coordinate::Scalar(0.0),
                    y: Coordinate::Scalar(0.0),
                },
                width: 1000.0,
                height: 100.0,
            },
            plot: Bounds::new(point(px(60.0), px(24.0)), size(px(800.0), px(400.0))),
            outer_right: px(900.0),
            units: [Unit::Milliseconds, Unit::Count],
            kind: PlotKind::Points,
            tails: HistogramTails::default(),
            interval_ms: None,
            y_down: false,
            trajectory: false,
            workspace: true,
            dark: true,
            scale_factor: 1.0,
        }
    }

    #[test]
    fn layout_identity_tracks_display_coordinates_style_dpi_and_bin_edges_not_counts() {
        let mut spec = spec();
        spec.kind = PlotKind::Histogram;
        spec.units[0] = Unit::Count;
        let bins = [HistogramBin {
            minimum: -0.5,
            maximum: 0.5,
            value: 2.0,
            count: 2,
        }];
        let layout = Layout {
            spec,
            bin_edges: grid_identity(&bins),
            tail_bands: Vec::new(),
            x_ticks: Vec::new(),
            y_ticks: Vec::new(),
            minor_grid: Default::default(),
            labels: Vec::new(),
        };
        assert!(layout.matches(spec, &bins));
        assert!(layout.matches(
            spec,
            &[HistogramBin {
                count: 20,
                value: 20.0,
                ..bins[0]
            }]
        ));
        assert!(!layout.matches(
            spec,
            &[HistogramBin {
                maximum: 1.5,
                ..bins[0]
            }]
        ));
        for changed in [
            Spec {
                scale_factor: 2.0,
                ..spec
            },
            Spec {
                dark: false,
                ..spec
            },
            Spec {
                y_down: true,
                ..spec
            },
            Spec {
                units: [Unit::Count, Unit::Percent],
                ..spec
            },
            Spec {
                interval_ms: Some(0.125),
                ..spec
            },
            Spec {
                tails: HistogramTails {
                    lower: false,
                    upper: true,
                },
                ..spec
            },
            Spec {
                viewport: Viewport {
                    width: 2000.0,
                    ..spec.viewport
                },
                ..spec
            },
            Spec {
                plot: Bounds::new(point(px(61.0), px(24.0)), spec.plot.size),
                ..spec
            },
        ] {
            assert!(!layout.matches(changed, &bins));
        }
        assert!(!layout.matches(spec, &[]));
    }

    #[test]
    fn gutter_reuses_unchanged_y_axes_and_ignores_horizontal_motion() {
        let mut cache = Cache::default();
        let view = spec().viewport;
        let width = cache.gutter(Unit::Count, view, 400.0);
        let before = cache.gutter;
        assert_eq!(
            width,
            cache.gutter(
                Unit::Count,
                Viewport {
                    width: 3000.0,
                    ..view
                },
                400.0
            )
        );
        assert_eq!(cache.gutter, before);
        cache.gutter(Unit::Milliseconds, view, 400.0);
        assert_ne!(cache.gutter, before);
    }
}
