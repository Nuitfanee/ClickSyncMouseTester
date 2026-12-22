use crate::product::performance_layout::PlotSpec;
use clicksync_chart::TimeBasis;
use clicksync_core::SessionSnapshot;
use serde::{Deserialize, Serialize, de::Deserializer, ser::SerializeSeq};
use std::collections::BTreeMap;
use std::{ops::Range, sync::Arc};

mod trajectory_gaps;
pub(crate) use trajectory_gaps::marked_trajectory_steps;
pub use trajectory_gaps::trajectory_step_in_range;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlotOptions {
    pub lines: bool,
    pub stems: bool,
    pub trend: bool,
    pub gaps: bool,
    pub gap_dataset: Option<u32>,
    /// Lines temporarily hid a selected trend; restore it when Lines is disabled.
    pub trend_suspended: bool,
}

impl PlotOptions {
    pub fn for_metric(metric: usize) -> Self {
        Self {
            lines: !matches!(metric, 0 | 1 | 5 | 6 | 17),
            stems: matches!(metric, 0 | 1 | 17),
            trend: matches!(metric, 0 | 1 | 5 | 17),
            ..Default::default()
        }
    }

    pub fn toggle_lines(&mut self) {
        self.lines = !self.lines;
        if self.lines {
            self.trend_suspended = self.trend;
            self.trend = false;
        } else {
            self.trend = std::mem::take(&mut self.trend_suspended);
        }
    }

    pub fn toggle_trend(&mut self) {
        self.trend_suspended = false;
        self.trend = !self.trend;
        if self.trend {
            self.lines = false;
        }
    }
}

/// Stable workspace-pane identity for saved display preferences.
///
/// Unlike a dataset key, this identity survives application restarts and data
/// replacement. Monitor preferences are scoped to the monitor slot, not the
/// metric currently occupying it.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotPreferencePane {
    Single,
    Upper,
    Lower,
    Trajectory,
    Monitor(u8),
}

impl PlotPreferencePane {
    fn is_valid(self) -> bool {
        match self {
            Self::Monitor(index) => usize::from(index) < crate::product::MAX_MONITORS,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistogramPreferenceScale {
    #[default]
    Percent,
    Count,
}

impl HistogramPreferenceScale {
    pub fn chart_scale(self) -> clicksync_chart::HistogramScale {
        match self {
            Self::Percent => clicksync_chart::HistogramScale::Percent,
            Self::Count => clicksync_chart::HistogramScale::Count,
        }
    }
}

impl From<clicksync_chart::HistogramScale> for HistogramPreferenceScale {
    fn from(scale: clicksync_chart::HistogramScale) -> Self {
        match scale {
            clicksync_chart::HistogramScale::Percent => Self::Percent,
            clicksync_chart::HistogramScale::Count => Self::Count,
        }
    }
}

/// A user-selected fit policy. Follow is deliberately not a preference: it is
/// the automatic live-view strategy chosen by the chart request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotViewPreference {
    Global,
    Focus,
}

/// Per-pane plot choices. Dataset selection and fixed bin boundaries stay in the workspace.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetailPlotPreference {
    pub lines: bool,
    pub stems: bool,
    pub trend: bool,
    /// Retained across workspace changes in this run, but never read from or written to disk.
    pub gaps: bool,
    pub trend_suspended: bool,
    pub histogram_scale: HistogramPreferenceScale,
    pub view_preset: Option<PlotViewPreference>,
}

impl DetailPlotPreference {
    fn for_metric(metric: usize) -> Self {
        let options = PlotOptions::for_metric(metric);
        Self {
            lines: options.lines,
            stems: options.stems,
            trend: options.trend,
            gaps: options.gaps,
            trend_suspended: options.trend_suspended,
            histogram_scale: HistogramPreferenceScale::default(),
            view_preset: None,
        }
    }

    fn apply_to(self, mut options: PlotOptions) -> PlotOptions {
        options.lines = self.lines;
        options.stems = self.stems;
        options.trend = self.trend;
        options.gaps = self.gaps;
        options.trend_suspended = self.trend_suspended;
        options
    }

    fn update_layers(&mut self, options: PlotOptions) {
        self.lines = options.lines;
        self.stems = options.stems;
        self.trend = options.trend;
        self.gaps = options.gaps;
        self.trend_suspended = options.trend_suspended;
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct PlotPreferenceKey {
    pane: PlotPreferencePane,
    metric: usize,
    histogram: bool,
}

impl PlotPreferenceKey {
    fn new(pane: PlotPreferencePane, spec: PlotSpec) -> Option<Self> {
        (pane.is_valid() && spec.valid()).then_some(Self {
            pane,
            metric: spec.metric,
            histogram: spec.histogram,
        })
    }
}

/// User-selected detail layers and histogram scale, indexed by pane and plot.
///
/// The ordered map gives allocation-free lookups during UI rendering and stable
/// JSON ordering. JSON is written as an entry list so malformed preferences can
/// be discarded individually without losing other application settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailPlotPreferences {
    entries: BTreeMap<PlotPreferenceKey, DetailPlotPreference>,
}

impl DetailPlotPreferences {
    pub fn plot_options(&self, pane: PlotPreferencePane, spec: PlotSpec) -> Option<PlotOptions> {
        let key = PlotPreferenceKey::new(pane, spec)?;
        self.entries
            .get(&key)
            .copied()
            .map(|preference| preference.apply_to(PlotOptions::for_metric(spec.metric)))
    }

    pub fn set_plot_options(
        &mut self,
        pane: PlotPreferencePane,
        spec: PlotSpec,
        options: PlotOptions,
    ) {
        let Some(key) = PlotPreferenceKey::new(pane, spec) else {
            return;
        };
        self.entries
            .entry(key)
            .or_insert_with(|| DetailPlotPreference::for_metric(spec.metric))
            .update_layers(options);
    }

    pub fn histogram_scale(
        &self,
        pane: PlotPreferencePane,
        spec: PlotSpec,
    ) -> Option<HistogramPreferenceScale> {
        if !spec.histogram {
            return None;
        }
        let key = PlotPreferenceKey::new(pane, spec)?;
        self.entries
            .get(&key)
            .map(|preference| preference.histogram_scale)
    }

    pub fn set_histogram_scale(
        &mut self,
        pane: PlotPreferencePane,
        spec: PlotSpec,
        scale: HistogramPreferenceScale,
    ) {
        if !spec.histogram {
            return;
        }
        let Some(key) = PlotPreferenceKey::new(pane, spec) else {
            return;
        };
        self.entries
            .entry(key)
            .or_insert_with(|| DetailPlotPreference::for_metric(spec.metric))
            .histogram_scale = scale;
    }

    pub fn view_preset(
        &self,
        pane: PlotPreferencePane,
        spec: PlotSpec,
    ) -> Option<PlotViewPreference> {
        self.entries
            .get(&PlotPreferenceKey::new(pane, spec)?)
            .and_then(|preference| preference.view_preset)
    }

    pub fn set_view_preset(
        &mut self,
        pane: PlotPreferencePane,
        spec: PlotSpec,
        preset: PlotViewPreference,
    ) {
        if preset == PlotViewPreference::Focus && !spec.supports_focus() {
            return;
        }
        let Some(key) = PlotPreferenceKey::new(pane, spec) else {
            return;
        };
        self.entries
            .entry(key)
            .or_insert_with(|| DetailPlotPreference::for_metric(spec.metric))
            .view_preset = Some(preset);
    }
}

#[derive(Serialize)]
struct StoredPlotPreference {
    pane: PlotPreferencePane,
    metric: usize,
    histogram: bool,
    lines: bool,
    stems: bool,
    trend: bool,
    trend_suspended: bool,
    histogram_scale: HistogramPreferenceScale,
    view_preset: Option<PlotViewPreference>,
}

impl Serialize for DetailPlotPreferences {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut entries = serializer.serialize_seq(Some(self.entries.len()))?;
        for (key, preference) in &self.entries {
            entries.serialize_element(&StoredPlotPreference {
                pane: key.pane,
                metric: key.metric,
                histogram: key.histogram,
                lines: preference.lines,
                stems: preference.stems,
                trend: preference.trend,
                trend_suspended: preference.trend_suspended,
                histogram_scale: preference.histogram_scale,
                view_preset: preference.view_preset,
            })?;
        }
        entries.end()
    }
}

impl<'de> Deserialize<'de> for DetailPlotPreferences {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let Some(entries) = value.as_array() else {
            return Ok(Self::default());
        };
        let mut preferences = Self::default();
        for entry in entries {
            let Some(pane) = entry
                .get("pane")
                .cloned()
                .and_then(|pane| serde_json::from_value::<PlotPreferencePane>(pane).ok())
            else {
                continue;
            };
            let Some(metric) = entry
                .get("metric")
                .and_then(serde_json::Value::as_u64)
                .and_then(|metric| usize::try_from(metric).ok())
            else {
                continue;
            };
            let histogram = match entry.get("histogram") {
                Some(value) => match value.as_bool() {
                    Some(value) => value,
                    None => continue,
                },
                None => false,
            };
            let spec = PlotSpec { metric, histogram };
            let Some(key) = PlotPreferenceKey::new(pane, spec) else {
                continue;
            };

            let mut preference = DetailPlotPreference::for_metric(metric);
            for (name, target) in [
                ("lines", &mut preference.lines),
                ("stems", &mut preference.stems),
                ("trend", &mut preference.trend),
                ("trend_suspended", &mut preference.trend_suspended),
            ] {
                if let Some(value) = entry.get(name).and_then(serde_json::Value::as_bool) {
                    *target = value;
                }
            }
            if let Some(scale) = entry
                .get("histogram_scale")
                .cloned()
                .and_then(|scale| serde_json::from_value::<HistogramPreferenceScale>(scale).ok())
            {
                preference.histogram_scale = scale;
            }
            if let Some(preset) = entry
                .get("view_preset")
                .cloned()
                .and_then(|preset| serde_json::from_value::<PlotViewPreference>(preset).ok())
                && (preset != PlotViewPreference::Focus || spec.supports_focus())
            {
                preference.view_preset = Some(preset);
            }
            preferences.entries.insert(key, preference);
        }
        Ok(preferences)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlotAnalysis {
    pub range: Option<(f64, f64)>,
    pub options: PlotOptions,
}

#[derive(Clone)]
pub struct Group {
    pub key: u32,
    pub snapshot: Arc<SessionSnapshot>,
    pub cpi: Option<f64>,
    pub identity: String,
}

pub fn time_ms(snapshot: &SessionSnapshot, index: usize, logical: bool) -> Option<f64> {
    let event = snapshot.event_at(index)?;
    let basis = if logical {
        TimeBasis::Logical
    } else {
        TimeBasis::RawCapture
    };
    Some(basis.ticks(event) as f64 * 1000.0 / snapshot.timestamp_frequency() as f64)
}

/// Exact report endpoints only; never interpolate across a pause or a missing report.
pub fn time_index(snapshot: &SessionSnapshot, time: f64, logical: bool) -> Option<usize> {
    if !time.is_finite() || time < 0.0 {
        return None;
    }
    (0..snapshot.event_count()).find(|index| {
        time_ms(snapshot, *index, logical).is_some_and(|value| (value - time).abs() <= 0.000001)
    })
}

pub fn index_range(
    snapshot: &SessionSnapshot,
    range: Option<(f64, f64)>,
    logical: bool,
) -> Range<usize> {
    let Some((start, end)) = range else {
        return 0..snapshot.event_count();
    };
    let mut result = snapshot.event_count()..0;
    for index in 0..snapshot.event_count() {
        if time_ms(snapshot, index, logical).is_some_and(|time| time >= start && time <= end) {
            result.start = result.start.min(index);
            result.end = index + 1;
        }
    }
    if result.start > result.end {
        0..0
    } else {
        result
    }
}

pub fn convert_range(
    snapshot: &SessionSnapshot,
    range: (f64, f64),
    from_logical: bool,
) -> Option<(f64, f64)> {
    convert_group_range(&[snapshot], range, from_logical)
}

pub fn convert_group_range(
    snapshots: &[&SessionSnapshot],
    range: (f64, f64),
    from_logical: bool,
) -> Option<(f64, f64)> {
    // An interval in an unordered raw timeline may not remain contiguous in
    // logical time. Refuse that conversion instead of changing its reports.
    let mut mapped: Option<(f64, f64)> = None;
    for snapshot in snapshots {
        for index in 0..snapshot.event_count() {
            let time = time_ms(snapshot, index, from_logical)?;
            if time >= range.0 && time <= range.1 {
                let time = time_ms(snapshot, index, !from_logical)?;
                mapped = Some(mapped.map_or((time, time), |(a, b)| (a.min(time), b.max(time))));
            }
        }
    }
    let mapped = mapped?;
    for snapshot in snapshots {
        for index in 0..snapshot.event_count() {
            let from = time_ms(snapshot, index, from_logical)?;
            let to = time_ms(snapshot, index, !from_logical)?;
            if (from >= range.0 && from <= range.1) != (to >= mapped.0 && to <= mapped.1) {
                return None;
            }
        }
    }
    Some(mapped)
}

pub fn group_identity(snapshot: &SessionSnapshot, cpi: Option<f64>) -> String {
    group_identity_cancellable(snapshot, cpi, || Ok(())).expect("serializable session identity")
}

pub(crate) fn group_identity_cancellable(
    snapshot: &SessionSnapshot,
    cpi: Option<f64>,
    mut checkpoint: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<String> {
    checkpoint()?;
    struct Fingerprint(u64);
    impl std::io::Write for Fingerprint {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            for byte in bytes {
                self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut hash = Fingerprint(0xcbf29ce484222325);
    serde_json::to_writer(
        &mut hash,
        &(
            snapshot.metadata(),
            snapshot.timestamp_frequency(),
            snapshot.segments(),
            snapshot.capture_evidence(),
        ),
    )
    .expect("serializable session identity");
    for (index, event) in snapshot.events().enumerate() {
        if index.is_multiple_of(1024) { checkpoint()?; }
        serde_json::to_writer(&mut hash, &event).expect("serializable report");
    }
    checkpoint()?;
    Ok(format!(
        "{}-{:016x}-{:?}",
        snapshot.event_count(),
        hash.0,
        cpi.map(f64::to_bits)
    ))
}

pub fn same_group(
    a: &SessionSnapshot,
    a_cpi: Option<f64>,
    b: &SessionSnapshot,
    b_cpi: Option<f64>,
) -> bool {
    same_group_cancellable(a, a_cpi, b, b_cpi, || Ok(())).expect("infallible comparison")
}

pub(crate) fn same_group_cancellable(
    a: &SessionSnapshot,
    a_cpi: Option<f64>,
    b: &SessionSnapshot,
    b_cpi: Option<f64>,
    mut checkpoint: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<bool> {
    checkpoint()?;
    let same_metadata = a_cpi.map(f64::to_bits) == b_cpi.map(f64::to_bits)
        && a.timestamp_frequency() == b.timestamp_frequency()
        && a.capture_evidence() == b.capture_evidence()
        && a.metadata() == b.metadata()
        && a.segments() == b.segments()
        && a.event_count() == b.event_count();
    if !same_metadata { return Ok(false); }
    for (index, (left, right)) in a.events().zip(b.events()).enumerate() {
        if index.is_multiple_of(1024) { checkpoint()?; }
        if left != right { return Ok(false); }
    }
    checkpoint()?;
    Ok(true)
}

pub fn filter_query(
    query: &mut clicksync_chart::ExactQueryResult,
    range: Option<(f64, f64)>,
    basis: TimeBasis,
    frequency: u64,
) {
    let Some((start, end)) = range else { return };
    let selected = |event| {
        let time = basis.ticks(event) as f64 * 1000.0 / frequency as f64;
        time >= start && time <= end
    };
    query.samples.retain(|sample| {
        query
            .records
            .get(sample.source_index - query.requested_range.start)
            .is_some_and(|event| selected(*event))
    });
    query.records.retain(|event| selected(*event));
    query.histogram = None;
}

pub fn report_gaps(
    snapshot: &SessionSnapshot,
    basis: TimeBasis,
    range: Option<(f64, f64)>,
) -> Vec<[f64; 2]> {
    marked_report_gaps(snapshot, basis, range, &|| false)
        .expect("uncancelled report gaps")
        .into_iter()
        .map(|gap| gap.bounds)
        .collect()
}

#[derive(Clone, Copy)]
pub(crate) struct MarkedGap {
    pub bounds: [f64; 2],
    /// The original index of the report that ends this interval.
    pub source_index: usize,
}

pub(crate) fn marked_report_gaps(
    snapshot: &SessionSnapshot,
    basis: TimeBasis,
    range: Option<(f64, f64)>,
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<MarkedGap>, clicksync_chart::ChartError> {
    use clicksync_chart::{ChartError, analysis::statistics::sort_cancellable_by};
    if cancelled() { return Err(ChartError::Cancelled); }
    let frequency = snapshot.timestamp_frequency() as f64;
    let mut intervals = Vec::new();
    intervals.try_reserve_exact(snapshot.event_count().saturating_sub(1))
        .map_err(|_| ChartError::AllocationFailed)?;
    for index in 1..snapshot.event_count() {
        if index.is_multiple_of(1024) && cancelled() { return Err(ChartError::Cancelled); }
        let a = snapshot.event_at(index - 1).unwrap();
        let b = snapshot.event_at(index).unwrap();
        if basis == TimeBasis::RawCapture && a.session_segment_id != b.session_segment_id {
            continue;
        }
        let start = basis.ticks(a);
        let end = basis.ticks(b);
        if end <= start {
            continue;
        }
        let end_ms = end as f64 * 1000.0 / frequency;
        if range.is_some_and(|(a, b)| end_ms < a || end_ms > b) {
            continue;
        }
        intervals.push(MarkedGap {
            bounds: [start as f64 * 1000.0 / frequency, end_ms],
            source_index: index,
        });
    }
    let mut durations = Vec::new();
    durations.try_reserve_exact(intervals.len()).map_err(|_| ChartError::AllocationFailed)?;
    for chunk in intervals.chunks(1024) {
        if cancelled() { return Err(ChartError::Cancelled); }
        durations.extend(chunk.iter().map(|gap| gap.bounds[1] - gap.bounds[0]));
    }
    sort_cancellable_by(&mut durations, f64::total_cmp, cancelled)?;
    let median = if durations.is_empty() {
        0.0
    } else {
        let position = (durations.len() - 1) as f64 / 2.0;
        let lower = position.floor() as usize;
        let upper = position.ceil() as usize;
        durations[lower] + (durations[upper] - durations[lower]) * position.fract()
    };
    drop(durations);
    let mut kept = 0;
    for index in 0..intervals.len() {
        if index.is_multiple_of(1024) && cancelled() { return Err(ChartError::Cancelled); }
        let gap = intervals[index];
        if gap.bounds[1] - gap.bounds[0] > (median * 3.0).max(0.5) {
            intervals[kept] = gap;
            kept += 1;
        }
    }
    intervals.truncate(kept);
    sort_cancellable_by(&mut intervals, |a, b| {
        a.bounds[0].total_cmp(&b.bounds[0]).then(a.source_index.cmp(&b.source_index))
    }, cancelled)?;
    if cancelled() { return Err(ChartError::Cancelled); }
    Ok(intervals)
}

#[cfg(test)]
mod tests;
