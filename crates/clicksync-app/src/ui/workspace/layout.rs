use super::*;
use std::cell::Cell;

const TITLE_HEIGHT: f32 = 36.0;
const SPLITTER_HEIGHT: f32 = 12.0;
const MIN_PLOT_HEIGHT: f32 = 180.0;

#[derive(Default)]
pub(in crate::ui) struct SplitState {
    pub area: Rc<Cell<Bounds<gpui::Pixels>>>,
    pub focus: Option<gpui::FocusHandle>,
    gesture: Option<SplitDrag>,
    pending_frame: bool,
    token: u64,
}

struct SplitDrag {
    original: f64,
    preview: f64,
    start: gpui::Point<gpui::Pixels>,
    latest: gpui::Point<gpui::Pixels>,
    plot_height: f32,
}

impl SplitState {
    pub fn dragging(&self) -> bool {
        self.gesture.is_some()
    }
    pub fn ratio(&self, saved: f64) -> f64 {
        self.gesture.as_ref().map_or(saved, |drag| drag.preview)
    }
    pub fn cancel(&mut self) {
        self.gesture = None;
        self.pending_frame = false;
        self.token = self.token.wrapping_add(1);
    }
}

pub(in crate::ui) fn split_heights(height: f32, ratio: f64) -> [f32; 2] {
    let available = (height - TITLE_HEIGHT * 2.0 - SPLITTER_HEIGHT).max(MIN_PLOT_HEIGHT * 2.0);
    let upper = (ratio as f32 * available).clamp(MIN_PLOT_HEIGHT, available - MIN_PLOT_HEIGHT);
    [upper, available - upper]
}

impl GpuiHost {
    pub(in crate::ui) fn render_workspace_layout(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut body = if self.workspace.model.detailed() {
            self.render_plot_detail(window, cx)
        } else if self.workspace.model.mode == ChartLayoutMode::DualStacked {
            let area = self.workspace.split.area.clone();
            let height = f32::from(area.get().size.height);
            let height = if height > 0.0 {
                height
            } else {
                f32::from(window.viewport_size().height) - 116.0
            };
            let ratio = self
                .workspace
                .split
                .ratio(self.settings.performance_layout.split_ratio);
            let [upper, lower] = split_heights(height, ratio);
            let top = self.workspace.model.pane(0).unwrap();
            let bottom = self.workspace.model.pane(1).unwrap();
            let layout = self.workspace.interaction.as_ref().unwrap().layout_entity();
            let plots = div()
                .id("stacked-plot-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .relative()
                .child(
                    div()
                        .h(px(upper + lower + TITLE_HEIGHT * 2.0 + SPLITTER_HEIGHT))
                        .flex()
                        .flex_col()
                        .child(
                            self.workspace_pane(top, true, cx)
                                .h(px(upper + TITLE_HEIGHT))
                                .flex_shrink_0(),
                        )
                        .child(self.splitter(window, cx))
                        .child(
                            self.workspace_pane(bottom, true, cx)
                                .h(px(lower + TITLE_HEIGHT))
                                .flex_shrink_0(),
                        ),
                )
                .child(
                    canvas(
                        move |bounds, window, _| {
                            let previous = area.replace(bounds);
                            if previous.size != bounds.size {
                                let layout = layout.clone();
                                window.on_next_frame(move |_, cx| {
                                    let _ = layout.update(cx, |_, cx| cx.notify());
                                });
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                );
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(self.analysis_header(top.spec.metric, window, cx))
                .child(plots)
        } else {
            let viewport_width = f32::from(window.viewport_size().width);
            let narrow = viewport_width - 32.0 < 1120.0;
            let gutter = (viewport_width * 0.014).clamp(16.0, 28.0);
            let sidebar = ((viewport_width - gutter * 2.0) * 0.29).clamp(320.0, 500.0);
            let main = self
                .workspace_pane(self.workspace.model.pane(0).unwrap(), false, cx)
                .flex_1()
                .min_h(px(360.0));
            let mut monitors = div()
                .flex()
                .gap(px(8.0))
                .when(!narrow, |row| row.flex_col());
            for slot in 1..crate::chart::trial::MAX_DEMANDS {
                if let Some(pane) = self.workspace.model.pane(slot) {
                    monitors = monitors.child(
                        self.workspace_pane(pane, false, cx)
                            .flex_1()
                            .min_h(px(160.0)),
                    );
                }
            }
            let has_monitors = self.workspace.model.visible().count() > 1;
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(self.analysis_header(11, window, cx))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .gap(px(12.0))
                        .when(narrow, |row| row.flex_col())
                        .child(main)
                        .when(has_monitors, |row| {
                            row.child(
                                monitors
                                    .when(narrow, |row| row.h(px(210.0)).flex_shrink_0())
                                    .when(!narrow, |row| row.w(px(sidebar)).flex_shrink_0()),
                            )
                        }),
                )
        };
        let (opacity, animating) = self.workspace.motion.advance(std::time::Instant::now());
        if animating {
            window.request_animation_frame();
        }
        if let Some(frame) = &self.workspace.interaction {
            frame.set_opacity(opacity, cx);
        }
        // Cached views lay their contents out as a separate root. Flex growth
        // alone has no parent there; fill the bounds allocated by Content.
        body = body.size_full().relative().opacity(opacity);
        #[cfg(feature = "ui-restoration-probe")]
        {
            let actual = self
                .workspace
                .interaction
                .as_ref()
                .unwrap()
                .layout_actual
                .clone();
            body = body.child(
                canvas(move |bounds, _, _| actual.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .inset_0()
                    .size_full(),
            );
        }
        body
    }

    fn workspace_pane(
        &mut self,
        pane: PaneDescriptor,
        selectable: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let palette = design::Palette::for_theme(self.settings.dark);
        let metric = pane.spec.metric;
        let (quantity, zh, en) = crate::product::plot_metric(metric, pane.spec.histogram);
        let can_open = self.layout_configurable() && self.workspace.analysis.is_some();
        let can_fit =
            self.layout_configurable() && !self.workspace_plot_views(pane.slot).is_empty();
        let preset = self
            .workspace_plot_views(pane.slot)
            .first()
            .and_then(|view| view.borrow().view_preset());
        let mut title = div()
            .id(("pane-detail", pane.slot))
            .rounded(design::radius(design::RADIUS_COMPACT))
            .px(px(8.0))
            .h(px(TITLE_HEIGHT))
            .flex()
            .items_center()
            .gap(px(10.0))
            .min_w_0()
            .when(can_open, |row| {
                row.cursor_pointer()
                    .focusable()
                    .hover(move |style| style.bg(rgb(palette.hover)))
                    .active(move |style| style.bg(rgb(palette.selected)))
            })
            .child(
                div()
                    .text_size(px(if pane.id == PaneId::Trajectory {
                        18.0
                    } else {
                        14.0
                    }))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(format!(
                        "{}{}",
                        self.text(zh, en),
                        if pane.spec.histogram {
                            self.text("分布", " distribution")
                        } else {
                            ""
                        }
                    )),
            )
            .child(
                div()
                    .font_family(design::DISPLAY_FONT)
                    .text_size(px(12.0))
                    .text_color(rgb(palette.muted))
                    .child(crate::chart::labels::Unit::metric(quantity).symbol()),
            )
            .on_click(cx.listener(move |host, _, _, cx| {
                if can_open {
                    host.open_pane_detail(pane.id);
                    cx.notify();
                }
            }));
        #[cfg(feature = "ui-restoration-probe")]
        {
            title = title.relative().child(probe::control_bounds(
                self.workspace.pane_title_controls[pane.slot].clone(),
            ));
        }
        let sides = self
            .workspace
            .analysis
            .as_ref()
            .map(|a| a.input.datasets.len())
            .or_else(|| self.workspace.latest.as_ref().map(|p| p.datasets.len()))
            .unwrap_or(self.selected.len())
            .max(1);
        let axes = crate::product::secondary_metric(metric, pane.spec.histogram)
            .map(crate::product::axis_symbols);
        if axes.is_some() || sides > 1 {
            let mut labels = div().flex().gap(px(6.0));
            for side in 0..sides.min(3) {
                let key = self
                    .workspace
                    .analysis
                    .as_ref()
                    .and_then(|a| a.input.datasets.get(side))
                    .map(|(key, _)| key);
                if key.is_some_and(|key| self.workspace.hidden_datasets.contains(key)) {
                    continue;
                }
                let name = ["A", "B", "C"][side];
                let color = crate::chart_view::dataset_color(self.settings.dark, side);
                if let Some([x, y]) = axes {
                    labels = labels
                        .child(legend(format!("{name}.{x}"), color, palette))
                        .child(legend(
                            format!("{name}.{y}"),
                            [0x55adcf, 0xe6b850, 0x9abbae][side],
                            palette,
                        ));
                } else {
                    labels = labels.child(legend(name, color, palette));
                }
            }
            title = title.child(labels);
        }
        let mut actions = div().flex().flex_shrink_0().items_center().gap(px(2.0));
        if selectable {
            actions = actions.child(
                menu_trigger(
                    format!("pane-select-{}", pane.slot),
                    self.text("图型", "Plot"),
                    palette,
                    self.workspace.plot_menu == Some(pane.id),
                    self.layout_configurable(),
                )
                .h(px(30.0))
                .on_click(cx.listener(move |host, _, _, cx| {
                    cx.stop_propagation();
                    if host.layout_configurable() {
                        host.workspace.plot_menu = if host.workspace.plot_menu == Some(pane.id) {
                            None
                        } else {
                            Some(pane.id)
                        };
                        host.workspace.detail_menu = false;
                        host.workspace.marks_menu = false;
                        host.workspace.data_menu = false;
                        host.workspace.mode_menu = false;
                        host.workspace.monitor_menu = false;
                        cx.notify();
                    }
                }))
                .map(|button| div().relative().child(button))
                .when(self.workspace.plot_menu == Some(pane.id), |row| {
                    row.child(gpui::deferred(self.analysis_menu(cx)).with_priority(3))
                }),
            );
        }
        if METRICS[metric].0 == clicksync_chart::Metric::Trajectory
            && self.workspace.analysis.is_some()
        {
            actions = actions.child(self.long_gap_control(pane, self.pane_options(pane).gaps, palette, cx));
        }
        actions = actions.child(
            view_preset_button(
                format!("pane-fit-{}", pane.slot),
                self.text("全局视图", "Global view"),
                palette,
                preset == Some(ViewPreset::Global),
                can_fit,
            )
            .h(px(30.0))
            .px(px(6.0))
            .on_click(cx.listener(move |host, _, _, cx| {
                cx.stop_propagation();
                if can_fit {
                    host.fit_workspace_pane(pane.slot, ViewPreset::Global, cx);
                }
            })),
        );
        if pane.spec.supports_focus() {
            actions = actions.child(
                view_preset_button(
                    format!("pane-focus-{}", pane.slot),
                    self.text("主体视图", "Focus view"),
                    palette,
                    preset == Some(ViewPreset::Focus),
                    can_fit,
                )
                .h(px(30.0))
                .px(px(6.0))
                .on_click(cx.listener(move |host, _, _, cx| {
                    cx.stop_propagation();
                    if can_fit {
                        host.fit_workspace_pane(pane.slot, ViewPreset::Focus, cx);
                    }
                })),
            );
        }
        let heading = div()
            .min_h(px(TITLE_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .relative()
            .child(title)
            .when(
                pane.id == PaneId::Trajectory && self.workspace_summary_groups() == 1,
                |row| row.child(self.workspace_summary_readout()),
            )
            .child(actions);
        div()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(heading)
            .child(self.pane_canvas(pane, cx))
    }

    pub(in crate::ui) fn fit_workspace_pane(
        &mut self,
        slot: usize,
        preset: ViewPreset,
        cx: &mut Context<Self>,
    ) {
        if self.lock.locked() || self.runtime.borrow().pending_action().is_some() {
            return;
        }
        let Some(pane) = self.workspace.model.pane(slot) else {
            return;
        };
        if preset == ViewPreset::Focus && !pane.spec.supports_focus() {
            return;
        }
        if preset == ViewPreset::Follow {
            return;
        }
        if let Some(view) = self.workspace_plot_views(slot).first() {
            match preset {
                ViewPreset::Global => view.borrow_mut().fit_trajectory(),
                ViewPreset::Focus => view.borrow_mut().fit_focus(),
                ViewPreset::Follow => unreachable!("Follow is not a selectable pane preset"),
            }
            let applied = view.borrow().view_preset() == Some(preset);
            self.sync_monitor_time(view);
            if applied {
                self.settings.performance_plot_preferences.set_view_preset(
                    pane.id.plot_preference_pane(),
                    pane.spec,
                    match preset {
                        ViewPreset::Global => {
                            crate::product::performance_analysis::PlotViewPreference::Global
                        }
                        ViewPreset::Focus => {
                            crate::product::performance_analysis::PlotViewPreference::Focus
                        }
                        ViewPreset::Follow => unreachable!(),
                    },
                );
                self.save_settings();
            }
            if let Some(frame) = &self.workspace.interaction {
                frame.notify_plots(cx);
                frame.notify_layout(cx);
            }
        }
    }

    pub(in crate::ui) fn pane_canvas(
        &self,
        pane: PaneDescriptor,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let slot = pane.slot;
        self.workspace_chart_canvas(slot, cx)
            .id(("pane-plot", slot))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |host, event: &gpui::MouseDownEvent, window, cx| {
                    if host.lock.locked() || host.workspace.split.dragging() {
                        return;
                    }
                    host.focus.focus(window);
                    if !event.modifiers.shift
                        && !event.modifiers.control
                        && !event.modifiers.alt
                        && !event.modifiers.platform
                        && host.can_start_from_canvas()
                    {
                        host.start_from_canvas(slot, event.position, window);
                        cx.notify();
                        return;
                    }
                    let fit = event.click_count == 2 && host.workspace.model.detailed();
                    host.begin_plot_press(slot, event.position, fit, cx);
                }),
            )
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(move |host, event: &gpui::MouseUpEvent, _, cx| {
                    host.end_inspection_press(slot, event.position, true, cx);
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(move |host, event: &gpui::MouseUpEvent, _, cx| {
                    host.end_inspection_press(slot, event.position, false, cx);
                }),
            )
            .on_scroll_wheel(
                cx.listener(move |host, event: &gpui::ScrollWheelEvent, _, cx| {
                    if !host.lock.locked()
                        && !host.workspace.split.dragging()
                        && let Some(view) = host.workspace_plot_views(slot).first()
                    {
                        view.borrow_mut().scroll_zoom(event);
                        host.sync_monitor_time(view);
                        host.notify_visible_plots(cx);
                        cx.stop_propagation();
                    }
                }),
            )
    }

    pub(in crate::ui) fn chart_mode_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let palette = design::Palette::for_theme(self.settings.dark);
        let enabled = self.layout_configurable();
        let mut picker = div().relative().child(
            menu_trigger(
                "workspace-mode",
                format!(
                    "{}{}",
                    self.text("布局：", "Layout: "),
                    self.workspace
                        .model
                        .layout_mode()
                        .label(self.settings.english)
                ),
                palette,
                self.workspace.mode_menu,
                enabled,
            )
            .on_click(cx.listener(|host, _, _, cx| {
                if host.layout_configurable() {
                    host.workspace.mode_menu = !host.workspace.mode_menu;
                    host.workspace.marks_menu = false;
                    host.workspace.plot_menu = None;
                    host.workspace.detail_menu = false;
                    host.workspace.data_menu = false;
                    host.workspace.monitor_menu = false;
                    cx.notify();
                }
            })),
        );
        if self.workspace.mode_menu {
            let mut menu = div()
                .absolute()
                .top(px(40.0))
                .left_0()
                .w(px(180.0))
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .rounded(design::radius(design::RADIUS_SURFACE))
                .border_1()
                .border_color(rgb(palette.hairline))
                .bg(rgb(palette.panel))
                .shadow_md()
                .occlude();
            for mode in ChartLayoutMode::ALL {
                menu = menu.child(
                    menu_item(
                        format!("chart-mode-{mode:?}"),
                        mode.label(self.settings.english),
                        palette,
                        self.workspace.model.layout_mode() == mode,
                        enabled,
                    )
                    .w_full()
                    .on_click(cx.listener(move |host, _, _, cx| {
                        cx.stop_propagation();
                        host.set_chart_mode(mode);
                        host.workspace.mode_menu = false;
                        cx.notify();
                    })),
                );
            }
            picker = picker.child(gpui::deferred(menu).with_priority(4));
        }
        picker
    }

    fn splitter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let palette = design::Palette::for_theme(self.settings.dark);
        let focus = self
            .workspace
            .split
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let enabled = self.layout_configurable();
        let focused = focus.is_focused(window);
        div()
            .h(px(SPLITTER_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .relative()
            .child(
                div()
                    .id("workspace-splitter")
                    .size_full()
                    .track_focus(&focus)
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(enabled, |bar| {
                        bar.cursor(gpui::CursorStyle::ResizeUpDown)
                            .hover(move |style| style.bg(rgb(palette.hover)))
                    })
                    .when(focused, |bar| bar.bg(rgb(palette.selected)))
                    .child(
                        div()
                            .w(px(48.0))
                            .h(px(3.0))
                            .rounded_full()
                            .bg(rgb(palette.muted)),
                    )
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |host, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            if !host.layout_configurable() {
                                return;
                            }
                            focus.focus(window);
                            if event.click_count == 2 {
                                host.commit_split_ratio(0.5, cx);
                            } else {
                                host.begin_split(event.position, cx);
                            }
                        }),
                    )
                    .on_key_down(cx.listener(|host, event: &gpui::KeyDownEvent, _, cx| {
                        let ratio = host.settings.performance_layout.split_ratio;
                        match event.keystroke.key.as_str() {
                            "up" | "left" => {
                                host.commit_split_ratio((ratio - 0.025).clamp(0.01, 0.99), cx)
                            }
                            "down" | "right" => {
                                host.commit_split_ratio((ratio + 0.025).clamp(0.01, 0.99), cx)
                            }
                            "home" => host.commit_split_ratio(0.5, cx),
                            "escape" => host.cancel_split(cx),
                            _ => {}
                        }
                        cx.stop_propagation();
                    })),
            )
    }

    fn begin_split(&mut self, position: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        self.workspace.split.cancel();
        let height = f32::from(self.workspace.split.area.get().size.height);
        let heights = split_heights(height, self.settings.performance_layout.split_ratio);
        let ratio = self.settings.performance_layout.split_ratio;
        self.workspace.split.gesture = Some(SplitDrag {
            original: f64::from(heights[0] / (heights[0] + heights[1])),
            preview: ratio,
            start: position,
            latest: position,
            plot_height: heights[0] + heights[1],
        });
        self.clear_analysis_hover();
        for pane in &self.workspace.panes {
            for view in &pane.views {
                view.borrow_mut().set_resize_preview(true);
            }
        }
        self.notify_visible_plots(cx);
    }

    pub(in crate::ui) fn queue_split_pointer(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = &mut self.workspace.split.gesture else {
            return;
        };
        drag.latest = position;
        if self.workspace.split.pending_frame {
            return;
        }
        self.workspace.split.pending_frame = true;
        let token = self.workspace.split.token;
        let host = cx.entity().downgrade();
        let window_id = self.lock.window_id();
        window.on_next_frame(move |_, cx| {
            let _ = host.update(cx, |host, cx| {
                if host.lock.window_id() == window_id && host.workspace.split.token == token {
                    host.flush_split_preview(cx);
                }
            });
        });
    }

    fn flush_split_preview(&mut self, cx: &mut Context<Self>) {
        self.workspace.split.pending_frame = false;
        let Some(drag) = &mut self.workspace.split.gesture else {
            return;
        };
        drag.preview = (drag.original
            + f64::from(f32::from(drag.latest.y - drag.start.y) / drag.plot_height))
        .clamp(0.01, 0.99);
        if let Some(frame) = &self.workspace.interaction {
            frame.notify_layout(cx);
        }
        self.notify_visible_plots(cx);
    }

    pub(in crate::ui) fn finish_split(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = &mut self.workspace.split.gesture {
            drag.latest = position;
            self.flush_split_preview(cx);
            let ratio = self.workspace.split.gesture.as_ref().unwrap().preview;
            self.commit_split_ratio(ratio, cx);
        }
    }

    pub(in crate::ui) fn cancel_split(&mut self, cx: &mut Context<Self>) {
        if !self.cancel_split_preview() {
            return;
        }
        if let Some(frame) = &self.workspace.interaction {
            frame.notify_layout(cx);
        }
        self.notify_visible_plots(cx);
    }

    pub(in crate::ui) fn cancel_split_preview(&mut self) -> bool {
        let dragging = self.workspace.split.dragging();
        self.workspace.split.cancel();
        if dragging {
            for pane in &self.workspace.panes {
                for view in &pane.views {
                    view.borrow_mut().set_resize_preview(false);
                }
            }
        }
        dragging
    }

    fn commit_split_ratio(&mut self, ratio: f64, cx: &mut Context<Self>) {
        if !self.layout_configurable() || !crate::product::performance_layout::valid_ratio(ratio) {
            return;
        }
        self.workspace.split.cancel();
        self.settings.performance_layout.split_ratio = ratio;
        self.update_pane_layer_limits();
        for pane in &self.workspace.panes {
            for view in &pane.views {
                view.borrow_mut().set_resize_preview(false);
            }
        }
        if let Some(frame) = &self.workspace.interaction {
            frame.notify_layout(cx);
        }
        self.notify_visible_plots(cx);
        self.save_settings();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_ratio_applies_to_plot_space_and_small_windows_keep_both_minima() {
        assert_eq!(split_heights(1084.0, 0.7), [700.0, 300.0]);
        assert_eq!(split_heights(200.0, 0.9), [180.0, 180.0]);
        assert_eq!(split_heights(1084.0, 0.01), [180.0, 820.0]);
    }
}
