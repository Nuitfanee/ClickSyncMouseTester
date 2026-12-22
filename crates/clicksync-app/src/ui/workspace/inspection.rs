use super::*;
use crate::chart_view::{InspectionAction, InspectionMode};
use clicksync_chart::analysis::histogram::HistogramBin;
use gpui::{Pixels, Point};

type View = Rc<RefCell<ChartView>>;

#[derive(Clone, Copy)]
enum Target {
    Report(usize),
    Bin(HistogramBin),
}

#[derive(Clone, Copy)]
struct Selection {
    slot: usize,
    key: u32,
    target: Target,
    trajectory_gap: bool,
}

#[derive(Clone, Copy)]
enum Held {
    Locked(Selection),
    PanPreview(Selection),
}

#[derive(Default)]
pub(in crate::ui) struct Inspection {
    source: Option<View>,
    pane: Option<usize>,
    dwell: Option<gpui::Task<()>>,
    ready: bool,
    held: Option<Held>,
    resume_after_move: Option<Point<Pixels>>,
    pressed_action: Option<(usize, InspectionAction)>,
    pressed_gap: Option<(u32, usize)>,
}

impl Inspection {
    pub(in crate::ui) fn is_locked(&self) -> bool {
        matches!(self.held, Some(Held::Locked(_)))
    }

    pub(in crate::ui) fn locked_report(&self) -> Option<(u32, usize)> {
        match self.held {
            Some(Held::Locked(Selection { key, target: Target::Report(index), .. })) => {
                Some((key, index))
            }
            _ => None,
        }
    }

    pub(super) fn is_held(&self) -> bool {
        self.held.is_some()
    }

    pub(super) fn follows_pointer(&self) -> bool {
        self.held.is_none() && self.resume_after_move.is_none()
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(in crate::ui) fn hover_status(&self) -> serde_json::Value {
        serde_json::json!({
            "pane": self.pane,
            "ready": self.ready,
            "has_source": self.source.is_some(),
            "panning": matches!(self.held, Some(Held::PanPreview(_))),
            "resume_after_move": self.resume_after_move.map(|p| [f32::from(p.x), f32::from(p.y)]),
            "dwell": self.dwell.is_some(),
        })
    }

    /// Only a new pointer gesture resumes hover, never a delayed presentation or a timer.
    pub(super) fn pointer_moved(&mut self, position: Point<Pixels>) {
        if self
            .resume_after_move
            .is_some_and(|at| ChartView::within_click_slop(at, position))
        {
            return;
        }
        self.resume_after_move = None;
        if matches!(self.held, Some(Held::PanPreview(_))) {
            self.held = None;
        }
    }
}

impl GpuiHost {
    fn inspection_selection(&self, slot: usize, view: &View) -> Option<Selection> {
        let view = view.borrow();
        let (result, key, target) = view
            .hit()
            .map(|(result, key, index)| (result, key, Target::Report(index)))
            .or_else(|| {
                view.histogram_hit()
                    .map(|(result, key, bin)| (result, key, Target::Bin(bin)))
            })?;
        let request = self.workspace.panes[slot].target.as_ref()?;
        (self.workspace.analysis.is_some()
            && result.eligible_for(request)
            && (!matches!(target, Target::Bin(_))
                || result.stage == crate::chart::ChartStage::Complete))
            .then_some(Selection {
                slot,
                key,
                target,
                trajectory_gap: view.hovered_trajectory_gap(),
            })
    }

    pub(in crate::ui) fn refresh_inspection_mode(&self) -> bool {
        let state = &self.workspace.inspection;
        let Some(source) = &state.source else {
            return false;
        };
        let mode = match state.held {
            Some(Held::Locked(selection)) => {
                let mark = match selection.target {
                    Target::Report(index) => self.workspace.marks.number(selection.key, index),
                    Target::Bin(_) => None,
                };
                InspectionMode::Locked { mark }
            }
            Some(Held::PanPreview(_)) => InspectionMode::Panning,
            None if state.ready => InspectionMode::Hover,
            None => InspectionMode::Hidden,
        };
        source.borrow_mut().set_inspection_mode(mode)
    }

    fn set_inspection_source(&mut self, next: Option<View>) -> bool {
        let state = &mut self.workspace.inspection;
        if state.source.is_none() && next.is_none() {
            return false;
        }
        if state
            .source
            .as_ref()
            .zip(next.as_ref())
            .is_some_and(|(a, b)| Rc::ptr_eq(a, b))
        {
            return false;
        }
        if let Some(previous) = state.source.take() {
            if let Some(view) = &next {
                view.borrow_mut()
                    .inherit_inspection_placement(&previous.borrow());
            }
            previous
                .borrow_mut()
                .set_inspection_mode(InspectionMode::Hidden);
        }
        state.source = next;
        true
    }

    pub(super) fn preview_inspection(
        &mut self,
        slot: usize,
        view: View,
        cx: &mut Context<Self>,
    ) -> bool {
        let valid = self.inspection_selection(slot, &view).is_some();
        let pane = valid.then_some(slot);
        let changed_pane = self.workspace.inspection.pane != pane;
        if changed_pane {
            let state = &mut self.workspace.inspection;
            state.pane = pane;
            state.ready = false;
            state.dwell = None;
            if valid {
                // One timer on entering a pane. Once open, the card follows each new white point.
                state.dwell = Some(cx.spawn(async move |host, cx| {
                    Timer::after(Duration::from_millis(150)).await;
                    let _ = host.update(cx, |host, cx| {
                        let state = &mut host.workspace.inspection;
                        if state.pane == pane && !state.is_locked() && state.source.is_some() {
                            state.ready = true;
                            if host.refresh_inspection_mode() {
                                host.notify_visible_plots(cx);
                            }
                        }
                    });
                }));
            }
        }
        let changed_source = self.set_inspection_source(valid.then_some(view.clone()));
        if valid && changed_source {
            self.workspace.selected_point = None;
        }
        let linked = self.update_analysis_hover_for(view);
        let mode_changed = self.refresh_inspection_mode();
        changed_source || linked || mode_changed
    }

    fn lock_inspection(&mut self, selection: Selection, view: View, cx: &mut Context<Self>) {
        self.cancel_analysis_pointer();
        self.set_inspection_source(Some(view.clone()));
        let state = &mut self.workspace.inspection;
        state.dwell = None;
        state.pane = Some(selection.slot);
        state.held = Some(Held::Locked(selection));
        state.resume_after_move = None;
        self.workspace.selected_point = None;
        self.update_analysis_hover_for(view);
        self.refresh_inspection_mode();
        self.notify_visible_plots(cx);
    }

    pub(in crate::ui) fn dismiss_inspection_at(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.clear_analysis_hover();
        self.workspace.inspection.resume_after_move = Some(position);
        self.notify_visible_plots(cx);
    }

    /// Rebind to the newly displayed prefix without consulting the last mouse position.
    pub(super) fn restore_held_inspection(&mut self, cx: &mut Context<Self>) {
        let Some(Held::Locked(selection) | Held::PanPreview(selection)) =
            self.workspace.inspection.held
        else {
            return;
        };
        let view = self
            .workspace_plot_views(selection.slot)
            .into_iter()
            .find(|view| view.borrow().dataset_key() == selection.key);
        // Sibling plots can publish while the source is still rebuilding its layers.
        let Some(view) = view else { return };
        let Some(result) = view.borrow().presented_result() else {
            return;
        };
        if !self.workspace.panes[selection.slot]
            .target
            .as_ref()
            .is_some_and(|target| result.eligible_for(target))
            || (matches!(selection.target, Target::Bin(_))
                && result.stage != crate::chart::ChartStage::Complete)
        {
            return;
        }
        let restored = match selection.target {
            Target::Report(index) => {
                let mut view = view.borrow_mut();
                let on_gap_segment = selection.trajectory_gap && view.visible_trajectory_gap(index);
                view.restore_report(index, on_gap_segment)
            }
            Target::Bin(bin) => view.borrow_mut().restore_bin(bin),
        };
        if restored && self.inspection_selection(selection.slot, &view).is_some() {
            self.set_inspection_source(Some(view.clone()));
            self.update_analysis_hover_for(view);
            self.refresh_inspection_mode();
            self.notify_visible_plots(cx);
        } else {
            self.clear_analysis_hover();
            self.notify_visible_plots(cx);
        }
    }

    pub(in crate::ui) fn locate_report(
        &mut self,
        key: u32,
        index: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.locate_report_from(None, key, index, cx)
    }

    pub(in crate::ui) fn locate_report_from(
        &mut self,
        preferred_slot: Option<usize>,
        key: u32,
        index: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.lock.locked() || self.workspace.analysis.is_none() {
            return false;
        }
        let slots: Vec<_> = preferred_slot
            .into_iter()
            .chain(
                self.workspace
                    .model
                    .visible()
                    .map(|pane| pane.slot)
                    .filter(|slot| Some(*slot) != preferred_slot),
            )
            .collect();
        for slot in slots {
            let views = self.workspace_plot_views(slot);
            let Some(view) = views.iter().find(|view| view.borrow().dataset_key() == key) else {
                continue;
            };
            // Use the clicked chart's report; only a local trajectory segment needs a gap card.
            let on_gap_segment = view.borrow().visible_trajectory_gap(index);
            if !view.borrow_mut().restore_report(index, on_gap_segment) {
                continue;
            }
            let Some(selection) = self.inspection_selection(slot, view) else {
                continue;
            };
            let reveal = view.borrow().hover_reveal_viewport();
            if let Some(viewport) = reveal {
                for member in &views {
                    member.borrow_mut().set_viewport(viewport, true);
                }
                self.sync_monitor_time(&views[0]);
            }
            self.lock_inspection(selection, view.clone(), cx);
            return true;
        }
        false
    }

    fn inspection_action_at(
        &self,
        slot: usize,
        position: Point<Pixels>,
    ) -> Option<InspectionAction> {
        let views = self.workspace_plot_views(slot);
        // The open card is painted above every dataset's badges.
        if let Some(source) = &self.workspace.inspection.source
            && views.iter().any(|view| Rc::ptr_eq(view, source))
            && let Some(action) = source.borrow().inspection_action_at(position)
        {
            return Some(action);
        }
        views
            .iter()
            .rev()
            .find_map(|view| view.borrow().inspection_action_at(position))
    }

    fn gap_at_press(
        &self,
        slot: usize,
        position: Point<Pixels>,
        hit: Option<InspectionAction>,
    ) -> Option<(u32, usize)> {
        let pane = self.workspace.model.pane(slot)?;
        if pane.spec != PlotSpec::TRAJECTORY
            || self.workspace.analysis.is_none()
            || !matches!(hit, None | Some(InspectionAction::OpenMark(_)))
        {
            return None;
        }
        let options = self.pane_options(pane);
        if !options.gaps {
            return None;
        }
        let key = options.gap_dataset?;
        let views = self.workspace_plot_views(slot);
        let primary = views.first()?;
        let view = views.iter().find(|view| view.borrow().dataset_key() == key)?;
        if !Rc::ptr_eq(view, primary) && !view.borrow().can_overlay(&primary.borrow()) {
            return None;
        }
        let (key, index) = view.borrow().trajectory_gap_at(position)?;
        if let Some(InspectionAction::OpenMark(number)) = hit
            && self.workspace.marks.report(number) != Some((key, index))
        {
            return None;
        }
        Some((key, index))
    }

    /// A locked card can extend over a neighbouring plot or the gutter between plots.
    pub(super) fn external_inspection_card_at(&self, position: Point<Pixels>) -> Option<usize> {
        let state = &self.workspace.inspection;
        let Some(Held::Locked(selection)) = state.held else {
            return None;
        };
        if self
            .workspace
            .interaction
            .as_ref()?
            .plot_bounds(selection.slot)
            .contains(&position)
        {
            return None;
        }
        state.source.as_ref()?.borrow().inspection_card_bounds()?
            .contains(&position)
            .then_some(selection.slot)
    }

    pub(super) fn begin_plot_press(
        &mut self,
        slot: usize,
        position: Point<Pixels>,
        fit: bool,
        cx: &mut Context<Self>,
    ) {
        let hit = self.inspection_action_at(slot, position);
        let gap = self.gap_at_press(slot, position, hit);
        self.workspace.inspection.pressed_gap = gap;
        // Gap segments and their badges share the ordinary click-versus-pan gesture.
        self.workspace.inspection.pressed_action = hit
            .filter(|hit| *hit != InspectionAction::Card && gap.is_none())
            .map(|action| (slot, action));
        if self.workspace.inspection.pressed_action.is_some() {
            return;
        }
        let views = self.workspace_plot_views(slot);
        let Some(primary) = views.first() else { return };
        if fit {
            primary.borrow_mut().fit_trajectory();
            if self.workspace.inspection.is_locked() {
                self.dismiss_inspection_at(position, cx);
            }
            cx.notify();
            return;
        }
        if self.workspace.analysis.is_none() {
            primary.borrow_mut().drag_start(position);
            return;
        }
        primary
            .borrow_mut()
            .inspection_press(position, hit == Some(InspectionAction::Card));
        if !primary.borrow().is_dragging() {
            return;
        }
        // Keep the report already on screen while the press becomes a click or a pan.
        self.cancel_analysis_pointer();
        let state = &self.workspace.inspection;
        if !state.is_held() {
            let selection = state
                .pane
                .zip(state.source.as_ref())
                .filter(|_| state.ready)
                .and_then(|(slot, view)| self.inspection_selection(slot, view));
            let state = &mut self.workspace.inspection;
            state.dwell = None;
            if let Some(selection) = selection {
                state.held = Some(Held::PanPreview(selection));
                self.refresh_inspection_mode();
            } else {
                state.pane = None;
            }
        }
    }

    pub(in crate::ui) fn end_inspection_press(
        &mut self,
        slot: usize,
        position: Point<Pixels>,
        inside: bool,
        cx: &mut Context<Self>,
    ) {
        let views = self.workspace_plot_views(slot);
        let Some(primary) = views.first() else { return };
        let inside = inside || self.external_inspection_card_at(position) == Some(slot);
        let click_origin = primary.borrow().inspection_click_origin(position);
        let dragged = primary.borrow().is_dragging() && click_origin.is_none();
        primary.borrow_mut().drag_end();
        if self
            .workspace
            .inspection
            .pressed_action
            .is_some_and(|(owner, _)| owner == slot)
        {
            let (_, action) = self.workspace.inspection.pressed_action.take().unwrap();
            if inside && self.inspection_action_at(slot, position) == Some(action) {
                match action {
                    InspectionAction::AddMark => {
                        if let Some(Held::Locked(Selection {
                            key,
                            target: Target::Report(index),
                            ..
                        })) = self.workspace.inspection.held
                        {
                            self.add_report_mark(key, index, cx);
                        }
                    }
                    InspectionAction::RemoveMark(number) => {
                        if let Some(report) = self.workspace.inspection.locked_report()
                            && self.workspace.marks.report(number) == Some(report)
                        {
                            self.remove_report_mark(number, position, cx);
                        }
                    }
                    InspectionAction::OpenMark(number) => {
                        if let Some((key, index)) = self.workspace.marks.report(number) {
                            self.locate_report_from(Some(slot), key, index, cx);
                        }
                    }
                    InspectionAction::Card => {}
                }
            }
            return;
        }
        if let Some(pressed_at) = click_origin.filter(|_| inside) {
            let pressed_gap = self.workspace.inspection.pressed_gap.take();
            if let Some((key, index)) = pressed_gap
                && self.gap_at_press(slot, position, self.inspection_action_at(slot, position))
                    == pressed_gap
            {
                if matches!(self.workspace.inspection.held, Some(Held::Locked(s))
                    if s.slot == slot && s.key == key && s.trajectory_gap && matches!(s.target, Target::Report(i) if i == index))
                {
                    self.dismiss_inspection_at(position, cx);
                    return;
                }
                if let Some(view) = views.iter().find(|v| v.borrow().dataset_key() == key)
                    && view.borrow_mut().restore_report(index, true)
                    && let Some(selection) = self.inspection_selection(slot, view)
                {
                    self.lock_inspection(selection, view.clone(), cx);
                    return;
                }
            }
            if self.workspace.inspection.is_locked() {
                self.dismiss_inspection_at(position, cx);
                return;
            }
            if let Some((view, _)) = ChartView::move_group_pointer(&views, pressed_at)
                && let Some(selection) = self.inspection_selection(slot, &view)
            {
                self.lock_inspection(selection, view, cx);
            } else {
                self.dismiss_inspection_at(position, cx);
            }
        } else if dragged {
            self.workspace.inspection.pressed_gap = None;
            if self.workspace.inspection.is_held() {
                if !self.workspace.inspection.is_locked() {
                    self.workspace.inspection.resume_after_move = Some(position);
                }
                self.restore_held_inspection(cx);
            } else {
                self.dismiss_inspection_at(position, cx);
            }
        }
    }
}
