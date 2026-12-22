use super::*;
use crate::{
    backend::SessionPrefix, chart::gaps::GapIndex,
    product::performance_analysis::trajectory_step_in_range,
};
use clicksync_chart::{DatasetId, FixedPrefix, TimeBasis};
use clicksync_core::SessionSnapshot;

#[derive(Clone)]
pub(super) struct GapLayer {
    pane: PaneDescriptor,
    pub(super) key: u32,
    index: Arc<GapIndex>,
    input: std::sync::Weak<SessionPrefix>,
    source: u64,
    range: Option<(f64, f64)>,
    basis: TimeBasis,
    filtered: Option<Rc<[usize]>>,
}

impl GapLayer {
    fn reports(&self) -> &[usize] {
        match (&self.filtered, self.range) {
            (Some(filtered), _) => filtered,
            (None, Some(_)) => self.index.trajectory_source_indices(),
            (None, None) => self.index.trajectory_all_source_indices(),
        }
    }

    fn refilter(
        &self,
        snapshot: &SessionSnapshot,
        basis: TimeBasis,
        range: Option<(f64, f64)>,
    ) -> Self {
        let filtered = range.map(|_| {
            self.index
                .trajectory_all_source_indices()
                .iter()
                .copied()
                .filter(|&id| trajectory_step_in_range(snapshot, id, basis, range))
                .collect()
        });
        Self {
            basis,
            range,
            filtered,
            ..self.clone()
        }
    }
}

// A refresh visits retained reports in source order. Each active layer advances
// through its selected reports once, even when several panes show the same device.
pub(super) fn in_source_order(layers: &[GapLayer], key: u32) -> impl FnMut(usize) -> bool + '_ {
    let mut lists: Vec<_> = layers.iter().filter(|layer| layer.key == key)
        .map(GapLayer::reports).collect();
    move |index| lists.iter_mut().any(|list| {
        while list.first().is_some_and(|&id| id < index) {
            *list = &list[1..];
        }
        list.first() == Some(&index)
    })
}

impl ReportMarks {
    pub(in crate::ui::workspace) fn close_gap_layers(&mut self) -> bool {
        if self.gap_layers.is_empty() {
            return false;
        }
        self.gap_layers.clear();
        self.refresh_entries();
        true
    }

    pub(super) fn is_gap(&self, key: u32, index: usize) -> bool {
        self.gap_layers
            .iter()
            .any(|layer| layer.key == key && layer.reports().binary_search(&index).is_ok())
    }

    fn install_gap_layer(&mut self, layer: GapLayer, snapshot: &SessionSnapshot) {
        let key = layer.key;
        let prefix = FixedPrefix::new(DatasetId(u64::from(key)), snapshot);
        // Source order gives new reports consecutive numbers, including on a second device.
        let reports = self.reports.entry(key).or_default();
        let selected = layer.reports();
        let mut retained = reports.as_slice();
        let mut added = Vec::with_capacity(if reports.is_empty() { selected.len() } else { 0 });
        for &id in selected {
            while retained.first().is_some_and(|mark| mark.badge.index < id) {
                retained = &retained[1..];
            }
            if retained.first().is_some_and(|mark| mark.badge.index == id)
                || self.dismissed.contains(&(key, id)) { continue; }
            if let Some(report) = clicksync_chart::query::trajectory_report(prefix, id) {
                self.last_number += 1;
                added.push(MarkedReport::new(self.last_number, key, id, report.interval_ms,
                    report.event.delta_x, report.event.delta_y));
            }
        }
        if reports.is_empty() {
            *reports = added;
        } else if let Some(first) = added.first() {
            if reports.last().unwrap().badge.index < first.badge.index {
                reports.append(&mut added);
            } else {
                let mut merged = Vec::with_capacity(reports.len() + added.len());
                let mut old = reports.iter().copied().peekable();
                for fresh in added {
                    while let Some(mark) = old.next_if(|mark| mark.badge.index < fresh.badge.index) {
                        merged.push(mark);
                    }
                    merged.push(fresh);
                }
                merged.extend(old);
                *reports = merged;
            }
        }
        if let Some(existing) = self
            .gap_layers
            .iter_mut()
            .find(|other| other.pane.id == layer.pane.id)
        {
            *existing = layer;
        } else {
            self.gap_layers.push(layer);
        }
    }
}

impl GpuiHost {
    pub(in crate::ui) fn sync_trajectory_gap_marks(&mut self) -> bool {
        let Some(analysis) = &self.workspace.analysis else {
            return self.workspace.marks.close_gap_layers();
        };
        let basis = if self.logical {
            TimeBasis::Logical
        } else {
            TimeBasis::RawCapture
        };
        let mut changed = false;
        // An enabled source stays active when a different chart or layout is on screen.
        for i in (0..self.workspace.marks.gap_layers.len()).rev() {
            let layer = &self.workspace.marks.gap_layers[i];
            let options = self.pane_options(layer.pane);
            let range_changed = layer.range != analysis.range;
            let basis_changed = layer.basis != basis;
            let current = options.gaps
                && options.gap_dataset == Some(layer.key)
                && self.import_identity == layer.source
                && std::ptr::eq(layer.input.as_ptr(), Arc::as_ptr(&analysis.input));
            if !current {
                self.workspace.marks.gap_layers.swap_remove(i);
                changed = true;
            } else if (range_changed || (analysis.range.is_some() && basis_changed))
                && let Some((_, snapshot)) = analysis
                    .input
                    .datasets
                    .iter()
                    .find(|(key, _)| *key == layer.key)
            {
                let layer = layer.refilter(snapshot, basis, analysis.range);
                self.workspace.marks.install_gap_layer(layer, snapshot);
                changed = true;
            }
        }
        for pane in self
            .workspace
            .model
            .visible()
            .filter(|pane| pane.spec == PlotSpec::TRAJECTORY)
        {
            let options = self.pane_options(pane);
            let Some(key) = options.gap_dataset.filter(|_| options.gaps) else {
                continue;
            };
            let Some(result) = self.workspace.panes[pane.slot].result.as_ref() else {
                continue;
            };
            let request = &result.request;
            let Some(applied) = &request.analysis else { continue };
            if request.kind != clicksync_chart::gpu::PlotKind::Trajectory
                || request.source_version != self.import_identity
                || !Arc::ptr_eq(&request.prefix, &analysis.input)
                || request.parameters.time_basis != basis
                || applied.range != analysis.range
                || !applied.options.gaps
                || applied.options.gap_dataset != Some(key)
            {
                continue;
            }
            let Some(dataset) = result.datasets.iter().find(|d| d.device_key == key) else { continue };
            let Some(index) = dataset.gaps.as_ref() else { continue };
            if self.workspace.marks.gap_layers.iter().any(|layer| {
                layer.pane.id == pane.id && layer.key == key && Arc::ptr_eq(&layer.index, index)
            }) {
                continue;
            }
            let Ok(snapshot) = result.snapshot(key) else { continue };
            let layer = GapLayer {
                pane,
                key,
                index: index.clone(),
                input: Arc::downgrade(&request.prefix),
                source: request.source_version,
                range: analysis.range,
                basis,
                // Query the worker's selected slice until a different range is requested.
                filtered: None,
            };
            self.workspace.marks.install_gap_layer(layer, snapshot);
            changed = true;
        }
        if changed {
            let locked_mark = self.workspace.inspection.locked_report()
                .and_then(|(key, index)| self.workspace.marks.number(key, index));
            self.workspace.marks.refresh_entries();
            if locked_mark.is_some_and(|number| self.workspace.marks.report(number).is_none()) {
                self.clear_analysis_hover();
            } else {
                self.refresh_inspection_mode();
            }
        }
        changed
    }
}
