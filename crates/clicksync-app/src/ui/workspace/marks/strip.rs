use super::*;
use gpui::{Pixels, SharedString, TextRun};
use std::ops::Range;

const GAP: f32 = 6.0;
const ARROW: f32 = 28.0;

struct Page {
    range: Range<usize>,
    previous: Option<usize>,
    next: Option<usize>,
}

impl Page {
    fn fit(
        len: usize,
        anchor: Option<usize>,
        available: Pixels,
        mut width: impl FnMut(usize) -> Pixels,
    ) -> Self {
        let fit = |indices: &mut dyn Iterator<Item = usize>,
                   room: Pixels,
                   width: &mut dyn FnMut(usize) -> Pixels| {
            let mut used = px(0.0);
            indices
                .take_while(|&i| {
                    let item = width(i);
                    let take = used + item <= room;
                    used += item + px(GAP);
                    take
                })
                .count()
        };
        if fit(&mut (0..len), available, &mut width) == len {
            return Self {
                range: 0..len,
                previous: None,
                next: None,
            };
        }
        let room = available - px(2.0 * (ARROW + GAP));
        let start = anchor.unwrap_or(len).min(len);
        let mut range = start..start + fit(&mut (start..len), room, &mut width);
        if range.end == len {
            range.start = len - fit(&mut (0..len).rev(), room, &mut width);
        }
        let previous = if range.start == 0 {
            None
        } else {
            // At least the preceding report becomes the next anchor, even if its
            // exceptionally long reading needs the toolbar to wrap onto another row.
            let count = fit(&mut (0..range.start).rev(), room, &mut width).max(1);
            Some(range.start - count)
        };
        let next = (range.end < len).then_some(range.end);
        Self {
            range,
            previous,
            next,
        }
    }

    fn paged(&self) -> bool {
        self.previous.is_some() || self.next.is_some()
    }
}

struct CardText {
    id: String,
    axes: String,
    metrics: String,
    badge_width: Pixels,
    width: Pixels,
}

impl CardText {
    fn new(
        host: &GpuiHost,
        mark: &MarkedReport,
        palette: design::Palette,
        window: &Window,
    ) -> Self {
        let (series, _) = host.mark_series(mark.badge.key, palette);
        let id = format!("{series}  #{}", mark.badge.index);
        let axes = format!("ΔX {}   ΔY {}", mark.dx, mark.dy);
        let metrics = format!(
            "{} {}   {} {} count",
            host.text("间隔", "Interval"),
            mark.interval(" ms"),
            host.text("步长", "Step"),
            mark.step()
        );
        let badge_width =
            (measure(&mark.badge.number.to_string(), 12.0, window) + px(10.0)).max(px(24.0));
        let top = measure(&id, 13.0, window) + px(8.0) + measure(&axes, 12.0, window);
        let bottom = measure(&metrics, 12.0, window);
        let width = badge_width + px(23.0) + top.max(bottom);
        Self {
            id,
            axes,
            metrics,
            badge_width,
            width,
        }
    }
}

fn measure(text: &str, font_size: f32, window: &Window) -> Pixels {
    let text: SharedString = text.to_owned().into();
    let run = TextRun {
        len: text.len(),
        font: design::tabular_display_font(),
        color: rgb(0).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text, px(font_size), &[run], None)
        .width
        .ceil()
}

impl GpuiHost {
    pub(in crate::ui) fn report_mark_strip(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let marks = &self.workspace.marks;
        let width = self.workspace.mark_shortcut_width.clone();
        let available = width.get();
        let layout = self.workspace.interaction.as_ref().unwrap().layout_entity();
        let mut strip = div()
            .flex_1()
            .min_w_0()
            .h(px(40.0))
            .flex()
            .items_center()
            .relative()
            .overflow_hidden()
            .gap(px(GAP))
            .whitespace_nowrap()
            .child(
                canvas(
                    move |bounds, window, _| {
                        if width.replace(bounds.size.width) != bounds.size.width {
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
        #[cfg(feature = "ui-restoration-probe")]
        {
            let controls = &self.workspace.mark_controls;
            controls.previous.set(Bounds::default());
            controls.next.set(Bounds::default());
            controls.chips.borrow_mut().clear();
        }
        if self.workspace.analysis.is_none() || !self.layout_configurable() {
            return strip;
        }
        let palette = design::Palette::for_theme(self.settings.dark);
        if marks.entries.is_empty() {
            let hint = self.text(
                "锁定报告点后，点「＋ 标记」",
                "Lock a report, then choose + Mark",
            );
            if self
                .workspace
                .model
                .visible()
                .any(|pane| !pane.spec.histogram)
                && measure(hint, 12.0, window) <= available
            {
                strip = strip.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(palette.muted))
                        .child(hint),
                );
            }
            return strip;
        }
        strip = strip.justify_center();
        let anchor = self.workspace.mark_page.get().map(|number| {
            marks
                .entries
                .partition_point(|mark| mark.badge.number < number)
                .min(marks.entries.len() - 1)
        });
        // Format each candidate once. Probing stops at the first card that does not fit.
        let mut cards = std::collections::BTreeMap::new();
        let mut width = |index: usize| {
            cards
                .entry(index)
                .or_insert_with(|| CardText::new(self, &marks.entries[index], palette, window))
                .width
        };
        let min = width(anchor.unwrap_or(marks.entries.len() - 1))
            + if marks.entries.len() > 1 {
                px(2.0 * (ARROW + GAP))
            } else {
                px(0.0)
            };
        strip = strip.min_w(min);
        if available < min {
            return strip;
        }
        let page = Page::fit(marks.entries.len(), anchor, available, width);
        if page.paged() {
            strip = strip.child(self.mark_page_arrow(true, page.previous, palette, cx));
        }
        #[cfg(feature = "ui-restoration-probe")]
        self.workspace.mark_controls.chips.borrow_mut().extend(
            marks.entries[page.range.clone()]
                .iter()
                .map(|mark| (mark.badge.number, Bounds::default())),
        );
        for index in page.range.clone() {
            strip = strip.child(self.mark_strip_button(
                &marks.entries[index],
                &cards[&index],
                palette,
                cx,
            ));
        }
        if page.paged() {
            strip = strip.child(self.mark_page_arrow(false, page.next, palette, cx));
        }
        strip
    }

    fn mark_page_arrow(
        &self,
        left: bool,
        target: Option<usize>,
        palette: design::Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let direction = if left { 1.0 } else { -1.0 };
        let icon = design::chevron(false, palette).with_transformation(
            gpui::Transformation::rotate(gpui::radians(direction * std::f32::consts::FRAC_PI_2)),
        );
        let button = div()
            .id(if left {
                "mark-page-left"
            } else {
                "mark-page-right"
            })
            .w(px(ARROW))
            .h(px(34.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(design::radius(design::RADIUS_COMPACT))
            .border_1()
            .border_color(gpui::transparent_black())
            .when(target.is_none(), |button| button.opacity(0.32))
            .when_some(target, |button, index| {
                let anchor = self.workspace.marks.entries[index].badge.number;
                button
                    .focusable()
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(palette.hover)))
                    .active(move |style| style.bg(rgb(palette.control_selected)))
                    .focus_visible(move |style| style.border_color(rgb(palette.mark)))
                    .on_click(cx.listener(move |host, _, _, cx| {
                        host.workspace.mark_page.set(Some(anchor));
                        if let Some(frame) = &host.workspace.interaction {
                            frame.notify_layout(cx);
                        }
                        cx.stop_propagation();
                    }))
            })
            .child(icon);
        #[cfg(feature = "ui-restoration-probe")]
        let button = {
            let controls = &self.workspace.mark_controls;
            let bounds = if left {
                &controls.previous
            } else {
                &controls.next
            };
            button
                .relative()
                .child(probe::control_bounds(bounds.clone()))
        };
        button
    }

    fn mark_strip_button(
        &self,
        mark: &MarkedReport,
        text: &CardText,
        palette: design::Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let number = mark.badge.number;
        let number_face = if mark.visible {
            palette.mark
        } else {
            palette.panel
        };
        let number_ink = if mark.visible {
            palette.panel
        } else {
            palette.muted
        };
        let main_ink = if mark.visible {
            palette.text
        } else {
            palette.muted
        };
        let padding = px(7.0);
        let highlight_border = px(1.25);
        let button = div()
            .id(("report-mark-toggle", number))
            .w(text.width)
            .h(px(38.0))
            .flex_shrink_0()
            .px(padding)
            .flex()
            .items_center()
            .gap(px(7.0))
            .rounded(design::radius(design::RADIUS_COMPACT))
            .border_1()
            .border_color(rgb(palette.hairline))
            .bg(rgb(if mark.visible {
                palette.panel
            } else {
                palette.background
            }))
            .focusable()
            .cursor_pointer()
            .hover(move |style| {
                style
                    .bg(rgb(palette.hover))
                    .border(highlight_border)
                    .border_color(rgb(palette.mark))
            })
            .active(move |style| style.bg(rgb(palette.control_selected)))
            .focus_visible(move |style| {
                // Focus participates in layout; keep the text inset unchanged.
                style
                    .px(padding + px(1.0) - highlight_border)
                    .border(highlight_border)
                    .border_color(rgb(palette.mark))
            })
            .child(
                div()
                    .w(text.badge_width)
                    .h(px(21.0))
                    .flex_shrink_0()
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(rgb(if mark.visible {
                        palette.mark
                    } else {
                        palette.muted
                    }))
                    .bg(rgb(number_face))
                    .text_color(rgb(number_ink))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font(design::tabular_display_font())
                    .text_size(px(12.0))
                    .child(number.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .font(design::tabular_display_font())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .line_height(px(16.0))
                                    .text_color(rgb(main_ink))
                                    .child(text.id.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .text_color(rgb(palette.muted))
                                    .child(text.axes.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(15.0))
                            .text_color(rgb(palette.muted))
                            .child(text.metrics.clone()),
                    ),
            )
            .on_click(cx.listener(move |host, _, window, cx| {
                host.toggle_report_mark(number, window, cx);
                cx.stop_propagation();
            }));
        #[cfg(feature = "ui-restoration-probe")]
        let button = {
            let chips = self.workspace.mark_controls.chips.clone();
            button.relative().child(
                canvas(
                    move |bounds, _, _| {
                        if let Some((_, recorded)) =
                            chips.borrow_mut().iter_mut().find(|(id, _)| *id == number)
                        {
                            *recorded = bounds;
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
        };
        button
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_cover_all_marks_in_both_directions_and_refit_after_removal() {
        let widths = [px(193.), px(218.), px(224.), px(346.)];
        for width in [420., 712., 1600.] {
            let fit =
                |count, anchor| Page::fit(count, anchor, px(width), |i| widths[i % widths.len()]);
            let last = fit(40, None);
            assert_eq!(last.range.end, 40);
            let mut page = last;
            let mut numbers = std::collections::BTreeSet::new();
            loop {
                let occupied = page
                    .range
                    .clone()
                    .fold(px(0.), |sum, i| sum + widths[i % widths.len()])
                    + px(GAP * (page.range.len() - 1) as f32 + 2. * (ARROW + GAP));
                assert!(occupied <= px(width));
                numbers.extend(page.range.clone());
                let Some(previous) = page.previous else { break };
                let prior = fit(40, Some(previous));
                assert!(prior.range.start < page.range.start);
                assert!(prior.range.end >= page.range.start);
                page = prior;
            }
            assert_eq!(
                numbers.into_iter().collect::<Vec<_>>(),
                (0..40).collect::<Vec<_>>()
            );
            while let Some(next) = page.next {
                let after = fit(40, Some(next));
                assert!(after.range.end > page.range.end);
                assert!(after.range.start <= page.range.end);
                page = after;
            }
            assert_eq!(page.range.end, 40);
            let removed = fit(11, Some(36));
            assert_eq!(removed.range.end, 11);
        }
        let whole = Page::fit(6, None, px(1194.), |_| px(194.));
        assert_eq!(whole.range, 0..6);
        assert!(!whole.paged());
        let one_pixel_short = Page::fit(6, None, px(1193.), |_| px(194.));
        assert_eq!(one_pixel_short.range, 1..6);
        assert!(one_pixel_short.paged());
    }
}
