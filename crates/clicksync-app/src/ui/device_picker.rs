//! Shared device presentation; classification and identity live in core::devices.
use super::*;
use clicksync_core::devices::{DeviceChoice, EndpointKind};

#[derive(Clone, Default)]
pub(super) struct Anchor(Rc<std::cell::Cell<Bounds<gpui::Pixels>>>);

pub(super) fn text_trigger(
    id: impl Into<gpui::SharedString>,
    label: Option<&str>,
    palette: design::Palette,
    english: bool,
    enabled: bool,
    open: bool,
    anchor: &Anchor,
) -> gpui::Stateful<gpui::Div> {
    trigger_content(id, label, english, open, palette, anchor)
        .h(px(42.0))
        .rounded(design::radius(design::RADIUS_CONTROL))
        .border_1()
        .border_color(rgb(palette.hairline))
        .bg(rgb(if open {
            palette.control_selected
        } else {
            palette.panel
        }))
        .text_size(px(design::Typography::for_language(english).combo))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(enabled, |row| {
            row.focusable()
                .cursor_pointer()
                .hover(move |style| {
                    style.bg(rgb(if open {
                        palette.control_selected
                    } else {
                        palette.hover
                    }))
                })
                .active(move |style| style.bg(rgb(palette.control_selected)))
                .focus_visible(move |style| style.border_color(rgb(palette.accent)))
        })
        .when(!enabled, |row| row.opacity(0.4))
}

fn trigger_content(
    id: impl Into<gpui::SharedString>,
    label: Option<&str>,
    english: bool,
    open: bool,
    palette: design::Palette,
    anchor: &Anchor,
) -> gpui::Stateful<gpui::Div> {
    let anchor = anchor.clone();
    let label = label.map_or_else(
        || {
            if english {
                "Select mouse".into()
            } else {
                "选择鼠标".into()
            }
        },
        str::to_owned,
    );
    div()
        .id(id.into())
        .relative()
        .w_full()
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(div().min_w_0().flex_1().truncate().child(label))
        .child(design::chevron(open, palette))
        .child(
            canvas(move |bounds, _, _| anchor.0.set(bounds), |_, _, _, _| {})
                .absolute()
                .inset_0()
                .size_full(),
        )
}

pub(super) fn option(
    id: impl Into<gpui::SharedString>,
    choice: &DeviceChoice,
    selected: bool,
    palette: design::Palette,
    english: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .relative()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(10.0))
        .rounded(design::radius(design::RADIUS_CONTROL))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(selected, |row| row.bg(rgb(palette.control_selected)))
        .focusable()
        .cursor_pointer()
        .hover(move |style| {
            style.bg(rgb(if selected {
                palette.control_selected
            } else {
                palette.hover
            }))
        })
        .active(move |style| style.bg(rgb(palette.control_selected)))
        .focus_visible(move |style| style.border_color(rgb(palette.accent)))
        .child(
            div()
                .w_full()
                .text_size(px(design::Typography::for_language(english).combo))
                .child(choice.label.clone()),
        )
        .child(
            div()
                .w_full()
                .text_size(px(11.0))
                .text_color(rgb(palette.muted))
                .child(choice.detail.clone()),
        )
        .when(choice.kind != EndpointKind::MotionCapable, |row| {
            row.child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(palette.muted))
                    .child(if english {
                        "Movement not yet observed"
                    } else {
                        "待确认运动"
                    }),
            )
        })
}

pub(super) fn popup(
    id: impl Into<gpui::SharedString>,
    palette: design::Palette,
    anchor: Anchor,
    dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .absolute()
        .top(px(46.0))
        .left_0()
        .w_full()
        .max_h(px(320.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(6.0))
        .rounded(design::radius(design::RADIUS_SURFACE))
        .bg(rgb(palette.panel))
        .border_1()
        .border_color(rgb(palette.hairline))
        .shadow_md()
        .occlude()
        .on_mouse_down_out(move |event, window, cx| {
            // The trigger and popup form one interaction; only clicks outside both dismiss.
            if !anchor.0.get().contains(&event.position) {
                dismiss(event, window, cx);
            }
        })
}
