use super::*;
use std::cell::Cell;

struct GapCopy {
    label: &'static str,
    description: &'static str,
}

impl GpuiHost {
    fn gap_copy(&self, trajectory: bool) -> GapCopy {
        if trajectory {
            GapCopy {
                label: self.text("标记轨迹长空隙", "Mark long trajectory gaps"),
                description: self.text(
                    "步长达到参考值的 3 倍加 2 count 就标记。同段前后各看最多 32 步，取非零步长的第 90 百分位；两侧可用时取较大值。",
                    "Mark steps at least 3 times the local reference plus 2 counts. Use the 90th percentile of nonzero steps from up to 32 neighboring steps on each side in the same segment. If both sides qualify, use the higher value.",
                ),
            }
        } else {
            GapCopy {
                label: self.text("标记时间长空隙", "Mark long time gaps"),
                description: self.text(
                    "相邻报告的间隔超过 0.5 ms，且超过当前分析范围内中位间隔的 3 倍时标记。",
                    "A report interval is marked if it exceeds both 0.5 ms and 3 times the median interval in the analysis range.",
                ),
            }
        }
    }

    pub(in crate::ui) fn long_gap_control(
        &self,
        pane: PaneDescriptor,
        selected: bool,
        palette: design::Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let trajectory = pane.spec == PlotSpec::TRAJECTORY;
        let copy = self.gap_copy(trajectory);
        let toggle = if self.workspace.model.detailed() {
            toggle_row("detail-option-3", copy.label, palette, selected, true)
                .flex_1()
                .min_w_0()
                .pl(px(2.0))
                .gap(px(4.0))
        } else {
            view_preset_button(
                format!("pane-trajectory-gaps-{}", pane.slot),
                copy.label,
                palette,
                selected,
                self.layout_configurable(),
            )
            .h(px(30.0))
            .pl(px(2.0))
            .pr(px(6.0))
        };
        let toggle = toggle
            .when(trajectory && selected, |button| {
                button.text_color(rgb(palette.mark))
            })
            .on_click(cx.listener(move |host, _, _, cx| {
                cx.stop_propagation();
                host.toggle_pane_gaps(pane);
                cx.notify();
            }));
        #[cfg(feature = "ui-restoration-probe")]
        let toggle = toggle.relative().child(probe::control_bounds(
            self.workspace.gap_controls[pane.slot].clone(),
        ));
        div()
            .flex()
            .items_center()
            .child(self.gap_help_button(pane, copy.description, palette, cx))
            .child(toggle)
    }

    fn gap_help_button(
        &self,
        pane: PaneDescriptor,
        description: &'static str,
        palette: design::Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let open = self.workspace.gap_help == Some(pane);
        let button = div()
            .id(("long-gap-help", pane.slot))
            .group("long-gap-help")
            .size(px(26.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .focusable()
            .cursor_pointer()
            .focus_visible(move |style| style.bg(rgb(palette.selected)))
            .child(
                gpui::svg()
                    .path("icons/question-circle.svg")
                    .with_alpha_mode(gpui::SvgAlphaMode::Coverage)
                    .size(px(12.0))
                    .text_color(rgb(if open { palette.text } else { palette.muted }))
                    .group_hover("long-gap-help", move |style| {
                        style.text_color(rgb(palette.text))
                    }),
            )
            .on_click(cx.listener(move |host, _, _, cx| {
                cx.stop_propagation();
                host.workspace.gap_help = (host.workspace.gap_help != Some(pane)).then_some(pane);
                cx.notify();
            }));
        #[cfg(feature = "ui-restoration-probe")]
        let button = button.relative().child(probe::control_bounds(
            self.workspace.gap_help_controls[pane.slot].clone(),
        ));
        div()
            .relative()
            .flex_none()
            .child(button)
            .when(open, |anchor| {
                let bounds = Rc::new(Cell::new(Bounds::default()));
                let hit = bounds.clone();
                let panel = div()
                    .id(("long-gap-method", pane.slot))
                    .occlude()
                    .w(px(272.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .whitespace_normal()
                    .cursor_default()
                    .bg(rgb(palette.panel))
                    .text_color(rgb(palette.text))
                    .rounded(design::radius(design::RADIUS_COMPACT))
                    .shadow_sm()
                    .border_1()
                    .border_color(rgb(palette.hairline))
                    .text_size(px(13.0))
                    .line_height(px(19.0))
                    .font_weight(gpui::FontWeight::NORMAL)
                    .on_mouse_down_out(cx.listener(
                        move |host, event: &gpui::MouseDownEvent, _, cx| {
                            // Let the question button handle its own second click.
                            if !hit.get().contains(&event.position) {
                                host.workspace.gap_help = None;
                                cx.notify();
                            }
                        },
                    ))
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(description);
                #[cfg(feature = "ui-restoration-probe")]
                let panel = panel
                    .relative()
                    .child(probe::control_bounds(self.workspace.gap_help_panel.clone()));
                let popover = div()
                    .absolute()
                    .left(px(-4.0))
                    .top(px(28.0))
                    .child(gpui::anchored().anchor(gpui::Corner::TopRight).child(panel));
                anchor
                    .child(
                        canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                            .absolute()
                            .inset_0()
                            .size_full(),
                    )
                    .child(gpui::deferred(popover).with_priority(3))
            })
    }
}
