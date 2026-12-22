use super::*;
use crate::product::performance_layout::{ChartLayoutMode, PerformanceLayout, PlotSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub(in crate::ui) enum PaneId {
    Single,
    Upper,
    Lower,
    Trajectory,
    Monitor(u8),
}

impl PaneId {
    pub(in crate::ui) fn plot_preference_pane(
        self,
    ) -> crate::product::performance_analysis::PlotPreferencePane {
        use crate::product::performance_analysis::PlotPreferencePane;
        match self {
            Self::Single => PlotPreferencePane::Single,
            Self::Upper => PlotPreferencePane::Upper,
            Self::Lower => PlotPreferencePane::Lower,
            Self::Trajectory => PlotPreferencePane::Trajectory,
            Self::Monitor(index) => PlotPreferencePane::Monitor(index),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(in crate::ui) struct PaneDescriptor {
    pub id: PaneId,
    pub slot: usize,
    pub spec: PlotSpec,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) enum WorkspaceRoute {
    #[default]
    Home,
    Detail {
        origin: PaneId,
        selected: PlotSpec,
    },
}

#[derive(Clone)]
pub(in crate::ui) struct WorkspaceModel {
    pub mode: ChartLayoutMode,
    pub route: WorkspaceRoute,
    roots: [Option<PaneDescriptor>; crate::chart::trial::MAX_DEMANDS],
    visible: [Option<PaneDescriptor>; crate::chart::trial::MAX_DEMANDS],
}

impl Default for WorkspaceModel {
    fn default() -> Self {
        Self::new(&PerformanceLayout::default(), &DEFAULT_MONITORS)
    }
}

impl WorkspaceModel {
    pub fn new(layout: &PerformanceLayout, monitors: &[usize]) -> Self {
        let mut roots = [None; crate::chart::trial::MAX_DEMANDS];
        let mut bind = |slot, id, spec| roots[slot] = Some(PaneDescriptor { id, slot, spec });
        match layout.mode {
            ChartLayoutMode::Single => bind(0, PaneId::Single, layout.single),
            ChartLayoutMode::DualStacked => {
                bind(0, PaneId::Upper, layout.upper);
                bind(1, PaneId::Lower, layout.lower);
            }
            ChartLayoutMode::Trajectory => {
                bind(0, PaneId::Trajectory, PlotSpec::TRAJECTORY);
                for (index, metric) in monitors.iter().copied().take(MAX_MONITORS).enumerate() {
                    bind(
                        index + 1,
                        PaneId::Monitor(index as u8),
                        PlotSpec::ordinary(metric),
                    );
                }
            }
        }
        Self {
            mode: layout.mode,
            route: WorkspaceRoute::Home,
            roots,
            visible: roots,
        }
    }

    pub fn visible(&self) -> impl Iterator<Item = PaneDescriptor> + '_ {
        self.visible.iter().copied().flatten()
    }

    pub fn roots(&self) -> impl Iterator<Item = PaneDescriptor> + '_ {
        self.roots.iter().copied().flatten()
    }

    pub fn pane(&self, slot: usize) -> Option<PaneDescriptor> {
        self.visible.get(slot).copied().flatten()
    }

    pub fn root(&self, slot: usize) -> Option<PaneDescriptor> {
        self.roots.get(slot).copied().flatten()
    }

    pub fn active(&self) -> PaneDescriptor {
        self.visible()
            .next()
            .expect("a workspace always has a visible pane")
    }

    pub fn layout_mode(&self) -> ChartLayoutMode {
        if self.is_detail() {
            ChartLayoutMode::Single
        } else {
            self.mode
        }
    }

    pub fn detailed(&self) -> bool {
        self.layout_mode() == ChartLayoutMode::Single
    }

    pub fn is_detail(&self) -> bool {
        matches!(self.route, WorkspaceRoute::Detail { .. })
    }

    pub fn open_detail(&mut self, origin: PaneId, selected: PlotSpec) -> bool {
        let Some(source) = self.roots().find(|pane| pane.id == origin) else {
            return false;
        };
        if !selected.valid() || self.mode == ChartLayoutMode::Single {
            return false;
        }
        self.route = WorkspaceRoute::Detail { origin, selected };
        self.visible = [None; crate::chart::trial::MAX_DEMANDS];
        self.visible[source.slot] = Some(PaneDescriptor {
            spec: selected,
            ..source
        });
        true
    }

    pub fn home(&mut self) {
        self.route = WorkspaceRoute::Home;
        self.visible = self.roots;
    }

    pub fn schedule(&self) -> crate::chart::trial::DemandSchedule {
        let mut order = [0; 6];
        let mut len = 0;
        let candidates: &[usize] = if self.is_detail() || self.mode != ChartLayoutMode::Trajectory {
            &[0, 1, 2, 3]
        } else {
            &[0, 1, 0, 2, 0, 3]
        };
        for &slot in candidates {
            if self.pane(slot).is_some() {
                order[len] = slot;
                len += 1;
            }
        }
        crate::chart::trial::DemandSchedule::new(&order[..len]).expect("bounded pane rotation")
    }
}

#[derive(Default)]
pub(in crate::ui) struct PaneState {
    pub failure: Option<(String, usize)>,
    pub recent: std::collections::VecDeque<Arc<ChartResult>>,
    pub target: Option<ChartRequest>,
    pub result: Option<Arc<ChartResult>>,
    pub views: Vec<Rc<RefCell<ChartView>>>,
    pub retained: Option<Arc<ChartResult>>,
    pub capture_viewport: Option<(u64, clicksync_chart::gpu::Viewport)>,
}

impl PaneState {
    pub fn retire(&mut self) {
        for view in self.views.drain(..) {
            view.borrow_mut().close();
        }
        self.target = None;
        self.result = None;
        self.retained = None;
        self.failure = None;
        self.recent.clear();
    }

    pub fn remember(&mut self) {
        if let Some(result) = self.result.take()
            && result.stage == crate::chart::ChartStage::Complete
        {
            self.recent.push_front(result);
            self.recent.truncate(2);
            // Four panes share the 1.5 GiB reclaimable cache target. Do not
            // eagerly retain a multi-gigabyte result merely because it is recent.
            while self.recent.iter().map(|result| result.retained_bytes()).sum::<usize>()
                > 1536 * 1024 * 1024 / crate::chart::trial::MAX_DEMANDS
            {
                self.recent.pop_back();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_resolve_exact_panes_and_detail_keeps_its_original_slot() {
        let layout = PerformanceLayout {
            mode: ChartLayoutMode::DualStacked,
            ..Default::default()
        };
        let mut model = WorkspaceModel::new(&layout, &DEFAULT_MONITORS);
        assert_eq!(
            model
                .visible()
                .map(|p| (p.id, p.slot, p.spec))
                .collect::<Vec<_>>(),
            [
                (PaneId::Upper, 0, PlotSpec::XY_COUNTS),
                (PaneId::Lower, 1, PlotSpec::INTERVAL),
            ]
        );
        assert!(model.open_detail(PaneId::Lower, PlotSpec::INTERVAL));
        assert_eq!(model.active().slot, 1);
        assert_eq!(model.visible().count(), 1);
        assert!(!model.schedule().includes(0));
        assert!(model.schedule().includes(1));
        model.home();
        assert_eq!(model.visible().count(), 2);
        let mut single = WorkspaceModel::new(
            &PerformanceLayout {
                mode: ChartLayoutMode::Single,
                single: PlotSpec::TRAJECTORY,
                ..Default::default()
            },
            &[],
        );
        assert!(single.detailed() && !single.is_detail());
        assert_eq!(single.active().id, PaneId::Single);
        assert!(!single.open_detail(PaneId::Single, PlotSpec::XY_COUNTS));
        assert!(!single.is_detail());
        assert_eq!(single.active().spec, PlotSpec::TRAJECTORY);
        let trajectory = WorkspaceModel::default();
        assert_eq!(trajectory.roots().count(), 4);
        assert_eq!(trajectory.active().spec, PlotSpec::TRAJECTORY);
    }
}
