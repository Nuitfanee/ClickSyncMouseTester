use super::*;
use std::time::{Duration, Instant};

const ROW_HEIGHT: f32 = 56.0;
const ROW_GAP: f32 = 10.0;
const SWITCH_DURATION: Duration = Duration::from_millis(160);
const HOVER_DURATION: Duration = Duration::from_millis(120);

struct Transition {
    from: f32,
    target: f32,
    started: Option<Instant>,
    duration: Duration,
}

impl Transition {
    fn new(value: f32) -> Self {
        Self {
            from: value,
            target: value,
            started: None,
            duration: Duration::ZERO,
        }
    }

    fn value(&self, now: Instant) -> f32 {
        let Some(started) = self.started else {
            return self.target;
        };
        let t = (now.saturating_duration_since(started).as_secs_f32()
            / self.duration.as_secs_f32())
        .clamp(0.0, 1.0);
        self.from + (self.target - self.from) * (1.0 - (1.0 - t).powi(3))
    }

    fn retarget(&mut self, target: f32, duration: Duration, now: Instant) {
        if self.target == target {
            return;
        }
        self.from = self.value(now);
        self.target = target;
        self.duration = duration;
        self.started = Some(now);
    }

    fn sample(&mut self, now: Instant) -> (f32, bool) {
        let value = self.value(now);
        if self
            .started
            .is_some_and(|start| now.saturating_duration_since(start) >= self.duration)
        {
            self.started = None;
        }
        (value, self.started.is_some())
    }
}

struct ModeMotion {
    selection: Transition,
    hover: [Transition; 2],
}

impl ModeMotion {
    fn new(dual: bool) -> Self {
        Self {
            selection: Transition::new(if dual { 1.0 } else { 0.0 }),
            hover: std::array::from_fn(|_| Transition::new(0.0)),
        }
    }
}

pub(super) fn render(
    host: &mut GpuiHost,
    disabled: bool,
    window: &mut Window,
    cx: &mut Context<GpuiHost>,
) -> gpui::Div {
    let palette = design::Palette::for_theme(host.settings.dark);
    let dual = host.workspace.dual;
    // Window-local state disappears with this control; first display is already settled.
    let motion = window.use_keyed_state("setup-mode-motion", cx, |_, _| ModeMotion::new(dual));
    let now = Instant::now();
    let (selection, hover) = motion.update(cx, |motion, _| {
        if disabled || !window.is_window_active() || host.menu.visible() {
            *motion = ModeMotion::new(dual);
        } else {
            motion
                .selection
                .retarget(if dual { 1.0 } else { 0.0 }, SWITCH_DURATION, now);
        }
        let (selection, mut moving) = motion.selection.sample(now);
        let hover = std::array::from_fn::<_, 2, _>(|index| {
            let (value, active) = motion.hover[index].sample(now);
            moving |= active;
            value
        });
        if moving {
            window.request_animation_frame();
        }
        (selection, hover)
    });
    let mut modes = div()
        .relative()
        .flex()
        .flex_col()
        .gap(px(ROW_GAP))
        .when(disabled, |modes| modes.opacity(0.4));
    for (index, (dual, zh, en)) in [
        (false, "单鼠标", "Single mouse"),
        (true, "双鼠标对比", "Compare two mice"),
    ]
    .into_iter()
    .enumerate()
    {
        let weight = if dual { selection } else { 1.0 - selection };
        let ink = rgb(palette.muted)
            .blend(gpui::Rgba {
                a: weight,
                ..rgb(palette.text)
            })
            .blend(gpui::Rgba {
                a: hover[index] * 0.55,
                ..rgb(palette.accent)
            });
        let feedback = motion.clone();
        modes = modes.child(
            div()
                .id(if dual { "mode-dual" } else { "mode-single" })
                .h(px(ROW_HEIGHT))
                .pl(px(36.0))
                .flex()
                .items_center()
                .font_weight(gpui::FontWeight::BOLD)
                .text_size(px(28.0))
                .text_color(ink)
                .when(!disabled, |item| {
                    item.cursor_pointer().active(|style| style.opacity(0.78))
                })
                .on_hover(cx.listener(move |_, hovered: &bool, window, cx| {
                    if disabled || !window.is_window_active() {
                        return;
                    }
                    feedback.update(cx, |motion, cx| {
                        motion.hover[index].retarget(
                            if *hovered { 1.0 } else { 0.0 },
                            HOVER_DURATION,
                            Instant::now(),
                        );
                        cx.notify();
                    });
                }))
                .child(
                    div()
                        .relative()
                        .left(px(hover[index] * 2.0))
                        .child(host.text(zh, en)),
                )
                .on_click(cx.listener(move |host, _, _, cx| {
                    if host.performance_setup_blocked() || host.workspace.dual == dual {
                        return;
                    }
                    host.workspace.dual = dual;
                    host.workspace.setup_requests.open_after_devices = false;
                    host.settings.performance_dual = dual;
                    host.save_settings();
                    host.device_menu = false;
                    if !dual {
                        host.selected.truncate(1);
                    }
                    cx.notify();
                })),
        );
    }
    // One indicator travels between the existing rows without moving either hit target.
    modes.child(
        div()
            .absolute()
            .left_0()
            .top(px((ROW_HEIGHT + ROW_GAP) * selection))
            .w(px(22.0))
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .font_family(design::DISPLAY_FONT)
            .font_weight(gpui::FontWeight::BOLD)
            .text_size(px(22.0))
            .text_color(rgb(palette.accent))
            .child("→"),
    )
}
