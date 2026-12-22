use super::*;
use std::cell::Cell;

pub(in crate::ui) struct Frame {
    content: gpui::Entity<Content>,
    layout: gpui::Entity<Layout>,
    #[cfg(feature = "ui-restoration-probe")]
    pub(super) layout_actual: Rc<Cell<Bounds<gpui::Pixels>>>,
    layout_available: Rc<Cell<Bounds<gpui::Pixels>>>,
    statistics_height: Rc<Cell<gpui::Pixels>>,
    statistics: gpui::Entity<Statistics>,
    visible: Cell<[bool; 4]>,
    view_presets: Cell<[Option<ViewPreset>; 4]>,
    plots: [gpui::Entity<Plot>; 4],
    summary: gpui::Entity<Readout>,
    gaps: gpui::Entity<GapReadout>,
    bounds: [Rc<Cell<Bounds<gpui::Pixels>>>; 7],
    gap_mask: Rc<Cell<Option<Bounds<gpui::Pixels>>>>,
    revision: Rc<Cell<u64>>,
    pointer: Option<(Rc<RefCell<ChartView>>, gpui::Point<gpui::Pixels>)>,
    pointer_pending: bool,
    last_pointer: Option<(Rc<RefCell<ChartView>>, gpui::Point<gpui::Pixels>)>,
    #[cfg(feature = "ui-restoration-probe")]
    pointer_observation: (u64, Option<(usize, [f32; 2])>, u64),
    #[cfg(feature = "ui-restoration-probe")]
    counts: Rc<Cell<[u64; 6]>>,
    #[cfg(feature = "ui-restoration-probe")]
    work: Rc<Cell<[u64; 8]>>,
}

struct Content {
    host: gpui::WeakEntity<GpuiHost>,
}

impl Render for Content {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.host
            .update(cx, |host, cx| {
                #[cfg(feature = "ui-restoration-probe")]
                let frame = host.workspace.interaction.as_ref().unwrap();
                #[cfg(feature = "ui-restoration-probe")]
                {
                    let mut counts = frame.counts.get();
                    counts[0] += 1;
                    frame.counts.set(counts);
                }
                host.render_workspace_content(window, cx)
            })
            .expect("workspace content belongs to its live host")
    }
}

pub(super) struct Layout {
    host: gpui::WeakEntity<GpuiHost>,
}
impl Render for Layout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.host
            .update(cx, |host, cx| {
                let frame = host.workspace.interaction.as_ref().unwrap();
                frame.revision.set(frame.revision.get().wrapping_add(1));
                #[cfg(feature = "ui-restoration-probe")]
                frame.record_work(0);
                frame.visible.set(std::array::from_fn(|slot| {
                    host.workspace.model.pane(slot).is_some()
                }));
                frame.view_presets.set(std::array::from_fn(|slot| {
                    host.workspace_plot_views(slot)
                        .first()
                        .and_then(|view| view.borrow().view_preset())
                }));
                for bounds in &frame.bounds {
                    bounds.set(Bounds::default());
                }
                host.render_workspace_layout(window, cx)
            })
            .expect("workspace layout belongs to its live host")
    }
}

struct Statistics {
    host: gpui::WeakEntity<GpuiHost>,
}
impl Render for Statistics {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (panel, height, layout) = self.host.update(cx, |host, cx| {
            let frame = host.workspace.interaction.as_ref().unwrap();
            #[cfg(feature = "ui-restoration-probe")]
            frame.record_work(5);
            let panel = host.detail_statistics(
                host.workspace.model.active().spec.metric,
                design::Palette::for_theme(host.settings.dark),
                cx,
            );
            (panel, frame.statistics_height.clone(), frame.layout.downgrade())
        }).expect("statistics belong to their live host");
        panel
        .w_full()
        .relative()
        .child(
            canvas(
                move |bounds, window, _| {
                    if height.replace(bounds.size.height) != bounds.size.height {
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
        )
    }
}

struct Plot {
    host: gpui::WeakEntity<GpuiHost>,
    slot: usize,
    opacity: f32,
    statistics: gpui::WeakEntity<Statistics>,
    presented: Rc<Cell<Option<(u64, u64, crate::chart::ChartStage)>>>,
    linked_value_timer: Option<(std::rc::Weak<RefCell<ChartView>>, gpui::Task<()>)>,
    #[cfg(feature = "ui-restoration-probe")]
    counter: (Rc<Cell<[u64; 6]>>, usize),
}

impl Plot {
    fn schedule_linked_value_settle(
        &mut self,
        primary: Option<&Rc<RefCell<ChartView>>>,
        cx: &Context<Self>,
    ) {
        let Some(primary) = primary.filter(|view| view.borrow().pending_linked_value_settle())
        else {
            self.linked_value_timer = None;
            return;
        };
        let target = Rc::downgrade(primary);
        if self
            .linked_value_timer
            .as_ref()
            .is_some_and(|(view, _)| view.ptr_eq(&target))
        {
            return;
        }

        // Crossing more reports updates the target without postponing the first deadline.
        let timer = cx.spawn(async |plot, cx| {
            Timer::after(Duration::from_millis(180)).await;
            let _ = plot.update(cx, |plot, cx| {
                if let Some((target, _timer)) = plot.linked_value_timer.take()
                    && let Some(view) = target.upgrade()
                    && view.borrow_mut().settle_linked_values()
                {
                    cx.notify();
                }
            });
        });
        self.linked_value_timer = Some((target, timer));
    }
}

impl Render for Plot {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = self.host.upgrade().expect("plot belongs to its live host");
        let host = host.read(cx);
        #[cfg(feature = "ui-restoration-probe")]
        host.workspace
            .interaction
            .as_ref()
            .unwrap()
            .record_work(self.slot + 1);
        // Bind data here, not as a side effect of rendering the cached controls.
        let views = host.workspace_plot_views(self.slot);
        self.schedule_linked_value_settle(views.first(), cx);
        for view in &views {
            view.borrow_mut().set_report_marks(host.workspace.marks.report_badges());
        }
        let pane = &host.workspace.panes[self.slot];
        let display_failure = views.iter().find_map(|view| view.borrow().display_failure());
        let retry_display = pane.failure.is_none() && display_failure.is_some();
        let failure = pane.failure.as_ref().map(|(error, _)| error.clone()).or_else(|| {
            display_failure.map(|(resource, message)| {
                format!("{}\n{message}", if resource {
                    host.text("显示缓存等待可用资源；保留相容图层，释放资源后自动重试。", "Display cache is waiting for resources; the compatible layer is retained and retries automatically.")
                } else { host.text("显示计算失败，可以重试。", "Display computation failed; retry is available.") })
            })
        });
        let loading = views.is_empty() && pane.target.is_some() && failure.is_none();
        let retry_host = self.host.clone();
        let retry_slot = self.slot;
        let has_records = host
            .workspace
            .analysis
            .as_ref()
            .map(|analysis| &analysis.input)
            .or(host.workspace.latest.as_ref())
            .is_some_and(|prefix| {
                prefix
                    .datasets
                    .iter()
                    .any(|(_, snapshot)| snapshot.event_count() > 0)
            });
        let show_empty_hint = views.is_empty()
            && !has_records
            && host.workspace.model.pane(self.slot).is_some_and(|pane| {
                host.lock.locked()
                    || host.workspace.model.detailed()
                    || !matches!(pane.id, PaneId::Monitor(_))
            });
        let empty_window = views
            .first()
            .is_some_and(|view| view.borrow().focus_window_empty());
        let preset_view = views.first().cloned();
        let pane_slot = self.slot;
        let palette = design::Palette::for_theme(host.settings.dark);
        let statistics = self.statistics.clone();
        let presented = self.presented.clone();
        let refresh_statistics =
            host.workspace.model.detailed() && host.workspace.analysis.is_some();
        let gap_host = self.host.clone();
        let link_host = self.host.clone();
        let link_context = host.workspace.analysis.as_ref().and_then(|_| {
            host.workspace.interaction.as_ref().map(|frame| {
                (frame.revision.clone(), host.lock.window_id())
            })
        });
        let main_plot = self.slot == host.workspace.model.active().slot;
        let pan_host = self.host.clone();
        let resource_host = self.host.clone();
        let inspection = host
            .workspace
            .interaction
            .as_ref()
            .unwrap()
            .inspection_overlay(&views);
        #[cfg(feature = "ui-restoration-probe")]
        let (counts, slot) = self.counter.clone();
        chart_canvas(
            views,
            (self.slot == 0).then(|| host.outcome.clone()),
            host.settings.dark,
            host.settings.english,
            host.workspace.inspection.locked_report(),
            move |scale, cx| {
                resource_host
                    .update(cx, |host, _| host.reconcile_pane_pixels(scale))
                    .unwrap_or(false)
            },
            move |_, window, cx| {
                let version = preset_view.as_ref().and_then(|view| view.borrow().presented_result())
                    .map(|result| result.publication_version());
                let changed = version.is_some_and(|version| presented.replace(Some(version)) != Some(version));
                if let Some(host) = gap_host.upgrade() {
                    let host = host.read(cx);
                    if let Some(frame) = &host.workspace.interaction {
                        let preset = preset_view
                            .as_ref()
                            .and_then(|view| view.borrow().view_preset());
                        let mut presets = frame.view_presets.get();
                        if presets[pane_slot] != preset {
                            presets[pane_slot] = preset;
                            frame.view_presets.set(presets);
                            let layout = frame.layout.downgrade();
                            window.on_next_frame(move |_, cx| {
                                let _ = layout.update(cx, |_, cx| cx.notify());
                            });
                        }
                        if main_plot && frame.bounds[5].get().size.height > px(0.0) {
                            let gaps = frame.gaps.clone();
                            let values = host.detail_gap_values();
                            gaps.update(cx, |gaps, cx| {
                                if gaps.values != values {
                                    gaps.values = values;
                                    cx.notify();
                                }
                            });
                        }
                    }
                }
                #[cfg(feature = "ui-restoration-probe")]
                if changed {
                    let mut next = counts.get();
                    next[slot + 1] += 1;
                    counts.set(next);
                }
                if changed && refresh_statistics {
                    let statistics = statistics.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = statistics.update(cx, |_, cx| cx.notify());
                    });
                }
                if changed && let Some((identity, window_id)) = link_context.clone() {
                    let link_host = link_host.clone();
                    // Never re-enter the host while a Plot/ChartView is borrowed
                    // in prepaint. The existing pointer queue coalesces panes.
                    window.on_next_frame(move |window, cx| {
                        let _ = link_host.update(cx, |host, cx| {
                            let Some(frame) = host.workspace.interaction.as_ref()
                                .filter(|frame| host.lock.window_id() == window_id
                                    && Rc::ptr_eq(&frame.revision, &identity)) else { return };
                            if host.workspace.inspection.is_held() {
                                host.restore_held_inspection(cx);
                                return;
                            }
                            let pointer = frame.last_pointer.clone();
                            if let Some((view, position)) = pointer
                                && host.workspace.analysis.is_some()
                            {
                                host.queue_analysis_pointer(view, position, window, cx);
                            }
                        });
                    });
                }
            },
            move |view, cx| {
                let _ = pan_host.update(cx, |host, cx| {
                    host.sync_monitor_time(&view);
                    if let Some(frame) = &host.workspace.interaction {
                        frame.notify_plots(cx);
                    }
                });
            },
        )
        .children(inspection)
        .when(failure.is_some() || loading, |plot| {
            let failed = failure.is_some();
            plot.child(div().absolute().top(px(10.0)).left(px(12.0)).max_w(px(480.0))
                .bg(rgb(palette.background)).px(px(10.0)).py(px(6.0)).text_size(px(12.0))
                .text_color(rgb(palette.text))
                .child(failure.unwrap_or_else(|| host.text("正在加载图表…", "Loading chart…").into()))
                .when(failed, |notice| notice.child(div().id(("retry-chart", retry_slot))
                    .cursor_pointer().mt(px(6.0)).child(host.text("重试", "Retry"))
                    .on_click(move |_, _, cx| { let _ = retry_host.update(cx, |host, cx| {
                        if retry_display {
                            for view in host.workspace_plot_views(retry_slot) { view.borrow().retry_display(); }
                            if let Some(frame) = &host.workspace.interaction { frame.notify_plot(retry_slot, cx); }
                        } else {
                            host.workspace.panes[retry_slot].target = None;
                            host.workspace.panes[retry_slot].failure = None;
                        }
                        cx.notify();
                    }); }))))
        })
        .when(show_empty_hint || empty_window, |plot| {
            plot.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .bg(rgb(palette.background))
                            .px(px(16.0))
                            .py(px(10.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(12.0))
                            .when(empty_window, |notice| {
                                notice
                                    .max_w(px(240.0))
                                    .mx(px(16.0))
                                    .gap(px(6.0))
                                    .text_center()
                            })
                            .child(
                                div()
                                    .text_size(px(if empty_window { 16.0 } else { 22.0 }))
                                    .text_color(rgb(palette.text))
                                    .child(if empty_window {
                                        host.text("此时间段暂无数据", "No data in this window")
                                    } else if host.lock.locked() {
                                        host.text("等待鼠标移动", "Waiting for movement")
                                    } else {
                                        host.text("准备记录", "Ready to record")
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(rgb(palette.muted))
                                    .child(if empty_window {
                                        host.text("切换全局视图", "Switch to Global view")
                                    } else if host.lock.locked() {
                                        host.text(
                                            "移动鼠标即可显示真实采样点",
                                            "Move the mouse to show captured samples",
                                        )
                                    } else {
                                        host.text(
                                            "点击绘图区或按 S 开始记录",
                                            "Click the plot or press S to start recording",
                                        )
                                    }),
                            ),
                    ),
            )
        })
        .opacity(self.opacity)
    }
}

#[derive(Default)]
struct Readout {
    text: String,
    ink: u32,
    dark: bool,
    english: bool,
    #[cfg(feature = "ui-restoration-probe")]
    work: Rc<Cell<[u64; 8]>>,
}

// The placeholder and cached readout share geometry; changing numbers never reflows the plots.
fn summary_layout() -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .content_center()
        .gap_x(px(20.0))
        .gap_y(px(4.0))
}

fn summary_group(english: bool) -> gpui::Div {
    div()
        .w(px(if english { 368.0 } else { 340.0 }))
        .h(px(28.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(12.0))
        .whitespace_nowrap()
}

impl Render for Readout {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "ui-restoration-probe")]
        {
            let mut work = self.work.get();
            work[6] += 1;
            self.work.set(work);
        }
        let mut rows = summary_layout()
            .size_full()
            .overflow_hidden()
            .text_size(px(13.0));
        for group in self.text.split('\n').filter(|group| !group.is_empty()) {
            let mut row = summary_group(self.english);
            for field in group.split('\t') {
                let mut cell = div().flex().items_center().gap(px(5.0)).flex_shrink_0();
                if let Some((label, value)) = field.split_once(':') {
                    cell = cell
                        .child(div().text_color(rgb(self.ink)).child(label.to_owned()))
                        .child(
                            div()
                                .font_family(design::DISPLAY_FONT)
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(value.to_owned()),
                        );
                } else {
                    cell = cell
                        .when(matches!(field, "A" | "B" | "C"), |cell| {
                            cell.child(div().w(px(10.0)).h(px(2.0)).bg(rgb(
                                crate::chart_view::dataset_color(
                                    self.dark,
                                    match field {
                                        "A" => 0,
                                        "B" => 1,
                                        _ => 2,
                                    },
                                ),
                            )))
                        })
                        .child(field.to_owned());
                }
                row = row.child(cell);
            }
            rows = rows.child(row);
        }
        rows
    }
}

struct GapReadout {
    host: gpui::WeakEntity<GpuiHost>,
    values: Option<(usize, crate::chart::gaps::GapStatistics)>,
    #[cfg(feature = "ui-restoration-probe")]
    rendered_values: Option<(usize, crate::chart::gaps::GapStatistics)>,
}

impl Render for GapReadout {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = self
            .host
            .upgrade()
            .expect("gap readout belongs to its live host");
        let host = host.read(cx);
        #[cfg(feature = "ui-restoration-probe")]
        host.workspace.interaction.as_ref().unwrap().record_work(7);
        #[cfg(feature = "ui-restoration-probe")]
        {
            self.rendered_values = self.values;
        }
        host.render_gap_statistics(self.values)
    }
}

impl Frame {
    fn new(
        host: &gpui::Entity<GpuiHost>,
        visible: [bool; crate::chart::trial::MAX_DEMANDS],
        cx: &mut Context<GpuiHost>,
    ) -> Self {
        #[cfg(feature = "ui-restoration-probe")]
        let counts = Rc::new(Cell::new([0; 6]));
        #[cfg(feature = "ui-restoration-probe")]
        let work = Rc::new(Cell::new([0; 8]));
        let content = cx.new(|cx| {
            // Direct host notifications refresh controls; plot notifications do not.
            #[cfg(feature = "ui-restoration-probe")]
            let notifications = counts.clone();
            cx.observe(host, move |_, _, cx| {
                #[cfg(feature = "ui-restoration-probe")]
                {
                    let mut counts = notifications.get();
                    counts[5] += 1;
                    notifications.set(counts);
                }
                cx.notify();
            })
            .detach();
            Content {
                host: host.downgrade(),
            }
        });
        let layout = cx.new(|cx| {
            cx.observe(host, |_, _, cx| cx.notify()).detach();
            Layout {
                host: host.downgrade(),
            }
        });
        let statistics = cx.new(|cx| {
            cx.observe(host, |_, _, cx| cx.notify()).detach();
            Statistics {
                host: host.downgrade(),
            }
        });
        let plots = std::array::from_fn(|slot| {
            cx.new(|_| Plot {
                host: host.downgrade(),
                slot,
                statistics: statistics.downgrade(),
                opacity: 1.0,
                presented: Rc::default(),
                linked_value_timer: None,
                #[cfg(feature = "ui-restoration-probe")]
                counter: (counts.clone(), slot),
            })
        });
        Self {
            content,
            layout,
            #[cfg(feature = "ui-restoration-probe")]
            layout_actual: Rc::default(),
            layout_available: Rc::default(),
            statistics_height: Rc::new(Cell::new(px(60.0))),
            statistics,
            visible: Cell::new(visible),
            view_presets: Cell::new([None; 4]),
            plots,
            summary: cx.new(|_| Readout {
                #[cfg(feature = "ui-restoration-probe")]
                work: work.clone(),
                ..Readout::default()
            }),
            gaps: cx.new(|_| GapReadout {
                host: host.downgrade(),
                values: None,
                #[cfg(feature = "ui-restoration-probe")]
                rendered_values: None,
            }),
            bounds: Default::default(),
            gap_mask: Rc::default(),
            revision: Rc::default(),
            pointer: None,
            pointer_pending: false,
            last_pointer: None,
            #[cfg(feature = "ui-restoration-probe")]
            pointer_observation: Default::default(),
            #[cfg(feature = "ui-restoration-probe")]
            counts,
            #[cfg(feature = "ui-restoration-probe")]
            work,
        }
    }

    pub(super) fn set_opacity(&self, opacity: f32, cx: &mut Context<GpuiHost>) {
        for plot in &self.plots {
            plot.update(cx, |plot, cx| {
                if plot.opacity != opacity {
                    plot.opacity = opacity;
                    cx.notify();
                }
            });
        }
    }

    pub(in crate::ui) fn notify_plot(&self, slot: usize, cx: &mut Context<GpuiHost>) {
        self.plots[slot].update(cx, |_, cx| cx.notify());
    }

    pub(in crate::ui) fn notify_plots(&self, cx: &mut Context<GpuiHost>) {
        for (slot, visible) in self.visible.get().into_iter().enumerate() {
            if visible {
                self.notify_plot(slot, cx);
            }
        }
    }
    pub(super) fn layout_entity(&self) -> gpui::WeakEntity<Layout> {
        self.layout.downgrade()
    }
    pub(super) fn plot_bounds(&self, slot: usize) -> Bounds<gpui::Pixels> {
        self.bounds[slot].get()
    }

    fn inspection_overlay(&self, views: &[Rc<RefCell<ChartView>>]) -> Option<gpui::Deferred> {
        let source = views
            .iter()
            .find(|view| view.borrow().has_inspection())?
            .clone();
        let workspace = self.bounds[..self.plots.len()]
            .iter()
            .map(|bounds| bounds.get())
            .filter(|bounds| !bounds.is_empty())
            .reduce(|a, b| a.union(&b))?
            .intersect(&self.layout_available.get());
        if workspace.is_empty() {
            return None;
        }
        let views = views.to_vec();
        // Paint after every plot surface, below the workspace's deferred menus.
        Some(gpui::deferred(
            canvas(
                |_, _, _| {},
                move |pane, _, window, cx| {
                    let primary = &views[0];
                    let visible = |view: &Rc<RefCell<ChartView>>| {
                        Rc::ptr_eq(view, primary) || view.borrow().can_overlay(&primary.borrow())
                    };
                    if views.iter().any(|view| view.borrow().capacity_blocked())
                        || !visible(&source)
                    {
                        return;
                    }
                    let other_trajectories: Vec<_> = views
                        .iter()
                        .filter(|view| !Rc::ptr_eq(view, &source) && visible(view))
                        .filter_map(|view| view.borrow().presented_trajectory_index())
                        .collect();
                    source
                        .borrow_mut()
                        .paint_inspection(pane, workspace, &other_trajectories, window, cx);
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        ))
    }

    pub(super) fn notify_layout(&self, cx: &mut Context<GpuiHost>) {
        self.layout.update(cx, |_, cx| cx.notify());
    }

    pub(super) fn notify_summary(&self, cx: &mut Context<GpuiHost>) {
        self.summary.update(cx, |_, cx| cx.notify());
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(in crate::ui) fn counts(&self) -> [u64; 6] {
        self.counts.get()
    }
    #[cfg(feature = "ui-restoration-probe")]
    fn record_work(&self, index: usize) {
        let mut work = self.work.get();
        work[index] += 1;
        self.work.set(work);
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(in crate::ui) fn work_report(&self) -> serde_json::Value {
        let work = self.work.get();
        serde_json::json!({
            "layout_rebuilds": work[0], "plot_rebuilds": &work[1..5],
            "statistics_rebuilds": work[5], "summary_rebuilds": work[6],
            "gap_readout_rebuilds": work[7],
            "content_rebuilds": self.counts()[0], "host_notifications": self.counts()[5],
        })
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(in crate::ui) fn gap_values(
        &self,
        cx: &gpui::App,
    ) -> Option<(usize, crate::chart::gaps::GapStatistics)> {
        (self.bounds[5].get().size.height > px(0.0))
            .then(|| self.gaps.read(cx).rendered_values)
            .flatten()
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(in crate::ui) fn layout_report(&self) -> serde_json::Value {
        serde_json::json!({
            "counts": self.counts(),
            "work": self.work_report(),
            "pointer": self.pointer_observation,
            "layout_actual": format!("{:?}", self.layout_actual.get()),
            "layout_available": format!("{:?}", self.layout_available.get()),
            "revision": self.revision.get(),
            "view_presets": self.view_presets.get(),
            "bounds": self.bounds.each_ref().map(|bounds| {
                let bounds = bounds.get();
                [f32::from(bounds.left()), f32::from(bounds.top()),
                    f32::from(bounds.size.width), f32::from(bounds.size.height)]
            }),
        })
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(in crate::ui) fn fills_available_layout(&self) -> bool {
        let actual = self.layout_actual.get();
        let available = self.layout_available.get();
        available.size.width > px(0.0)
            && available.size.height > px(0.0)
            && (f32::from(actual.size.width - available.size.width)).abs() <= 0.5
            && (f32::from(actual.size.height - available.size.height)).abs() <= 0.5
            && (f32::from(actual.origin.x - available.origin.x)).abs() <= 0.5
            && (f32::from(actual.origin.y - available.origin.y)).abs() <= 0.5
    }
}

impl GpuiHost {
    pub(in crate::ui) fn render_workspace(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let host = cx.entity();
        if self.workspace.interaction.is_none() {
            let visible = std::array::from_fn(|slot| self.workspace.model.pane(slot).is_some());
            self.workspace.interaction = Some(Frame::new(&host, visible, cx));
        }
        self.sync_summary_readout(cx);
        let frame = self.workspace.interaction.as_ref().unwrap();
        let content = frame.content.clone();
        let overlays = frame.plots.iter().cloned().map(gpui::AnyView::from).chain([
            gpui::AnyView::from(frame.summary.clone()),
            gpui::AnyView::from(frame.gaps.clone()),
            gpui::AnyView::from(frame.statistics.clone()),
        ]);
        let mut root = div()
            .id("workspace-frame")
            .when(!self.custom_chrome, |root| {
                root.track_focus(&self.focus).on_key_down(
                    cx.listener(|host, event, window, cx| host.keyboard(event, window, cx)),
                )
            })
            .size_full()
            .relative()
            .font(design::ui_font())
            .text_size(px(13.0))
            .text_color(rgb(design::Palette::for_theme(self.settings.dark).text))
            .child(gpui::AnyView::from(content).cached(div().size_full().style().clone()));
        let layout = gpui::AnyView::from(frame.layout.clone());
        let layout_bounds = frame.layout_available.clone();
        root = root.child(
            canvas(
                move |_, window, cx| {
                    let bounds = layout_bounds.get();
                    if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
                        return None;
                    }
                    let mut element = layout
                        .clone()
                        .cached(div().size_full().style().clone())
                        .into_any_element();
                    element.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                    Some(element)
                },
                |_, element, window, cx| {
                    if let Some(mut element) = element {
                        element.paint(window, cx);
                    }
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        );
        for (slot, view) in overlays.enumerate() {
            let bounds = frame.bounds[slot].clone();
            let revision = frame.revision.clone();
            let mask = frame.gap_mask.clone();
            root = root.child(
                canvas(
                    move |_, window, cx| {
                        let bounds = bounds.get();
                        if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
                            return None;
                        }
                        // Content can change layout/state during this frame's prepaint.
                        let mut element = div()
                            .id(("plot-frame", revision.get()))
                            .size_full()
                            .child(view.cached(if slot == 6 {
                                div().w_full().style().clone()
                            } else {
                                div().size_full().style().clone()
                            }))
                            .into_any_element();
                        // The metric list scrolls; its sibling cache must retain the inspector's clip.
                        let mask = if slot == 5 || slot == 6 {
                            mask.get().map(|bounds| gpui::ContentMask { bounds })
                        } else {
                            None
                        };
                        window.with_content_mask(mask.clone(), |window| {
                            element.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                        });
                        Some((element, mask))
                    },
                    |_, element, window, cx| {
                        if let Some((mut element, mask)) = element {
                            window.with_content_mask(mask, |window| element.paint(window, cx));
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            );
        }
        let pointer_host = host.downgrade();
        let pointer_layer = div()
            .absolute()
            .inset_0()
            .size_full()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|host, event: &gpui::MouseDownEvent, window, cx| {
                    if let Some(slot) = host.external_inspection_card_at(event.position) {
                        host.focus.focus(window);
                        host.begin_plot_press(slot, event.position, false, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(|host, event: &gpui::ScrollWheelEvent, _, cx| {
                if host.external_inspection_card_at(event.position).is_some() {
                    cx.stop_propagation();
                }
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let host = pointer_host.clone();
                        window.on_mouse_event(
                            move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    let _ = host.update(cx, |host, cx| {
                                        host.route_workspace_pointer(event, window, cx)
                                    });
                                }
                            },
                        );
                    },
                )
                .size_full(),
            );
        root.child(pointer_layer)
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|host, event: &gpui::MouseUpEvent, _, cx| {
                    if host.workspace.split.dragging() {
                        host.finish_split(event.position, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|host, event: &gpui::MouseUpEvent, _, cx| {
                    if host.workspace.split.dragging() {
                        host.finish_split(event.position, cx);
                        cx.stop_propagation();
                    }
                }),
            )
    }

    fn route_workspace_pointer(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.split.dragging() {
            if event.pressed_button == Some(gpui::MouseButton::Left) {
                self.queue_split_pointer(event.position, window, cx);
            } else {
                self.finish_split(event.position, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.workspace.inspection.is_locked()
            || event.pressed_button.is_some()
            || self.lock.locked()
            || self.menu.visible()
            || self.workspace.mode_menu
            || self.workspace.plot_menu.is_some()
            || self.workspace.detail_menu
            || self.workspace.data_menu
            || self.workspace.monitor_menu
            || self.workspace.marks_menu
            || self.workspace.gap_help.is_some()
        {
            return;
        }
        self.workspace.inspection.pointer_moved(event.position);
        // Native callbacks from the previous render can arrive before its replacement frame.
        let Some(frame) = &self.workspace.interaction else {
            return;
        };
        let pane = self
            .workspace
            .model
            .visible()
            .find(|pane| frame.bounds[pane.slot].get().contains(&event.position));
        let chart = pane
            .and_then(|pane| self.workspace_plot_views(pane.slot).first().cloned())
            .or_else(|| self.workspace.selected_point.and_then(|_| self.analysis_chart()));
        if let Some(chart) = chart {
            self.queue_analysis_pointer(chart, event.position, window, cx);
        }
    }

    pub(super) fn workspace_layout_canvas(&self, _: &mut Context<Self>) -> gpui::Div {
        let frame = self.workspace.interaction.as_ref().unwrap();
        let available = frame.layout_available.clone();
        div().flex_1().min_h_0().relative().child(
            canvas(move |bounds, _, _| available.set(bounds), |_, _, _, _| {})
                .absolute()
                .inset_0()
                .size_full(),
        )
    }

    pub(in crate::ui) fn workspace_statistics_readout(&self) -> gpui::Div {
        let frame = self.workspace.interaction.as_ref().unwrap();
        let bounds = frame.bounds[6].clone();
        let mask = frame.gap_mask.clone();
        div()
            .h(frame.statistics_height.get())
            .flex_shrink_0()
            .relative()
            .child(
                canvas(
                    move |actual, window, _| {
                        bounds.set(actual);
                        mask.set(Some(window.content_mask().bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
    }

    pub(super) fn notify_visible_plots(&self, cx: &mut Context<Self>) {
        if let Some(frame) = &self.workspace.interaction {
            for pane in self.workspace.model.visible() {
                frame.notify_plot(pane.slot, cx);
            }
        }
    }

    pub(in crate::ui) fn workspace_chart_canvas(
        &self,
        slot: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let frame = self.workspace.interaction.as_ref().unwrap();
        frame.notify_plot(slot, cx);
        let bounds = frame.bounds[slot].clone();
        let host = cx.entity().downgrade();
        div().size_full().flex_1().min_h_0().relative().child(
            canvas(
                move |actual, _, cx| {
                    bounds.set(actual);
                    let _ = host.update(cx, |host, _| {
                        let plot = crate::chart_view::workspace_plot_bounds(actual);
                        host.workspace.plot_bounds[slot] = plot;
                        if !host.workspace.model.is_detail() {
                            host.workspace.home_plot_bounds[slot] = plot;
                        }
                    });
                },
                |_, _, _, _| {},
            )
            .size_full(),
        )
    }

    pub(in crate::ui) fn workspace_plot_views(&self, slot: usize) -> Vec<Rc<RefCell<ChartView>>> {
        if self.workspace.model.pane(slot).is_none() {
            return Vec::new();
        }
        self.visible_views(self.workspace.panes[slot].views.iter().cloned())
    }

    fn workspace_plot_slot(&self, view: &Rc<RefCell<ChartView>>) -> usize {
        self.workspace
            .panes
            .iter()
            .position(|pane| {
                pane.views
                    .iter()
                    .any(|candidate| Rc::ptr_eq(candidate, view))
            })
            .unwrap_or(self.workspace.model.active().slot)
    }

    pub(in crate::ui) fn queue_analysis_pointer(
        &mut self,
        view: Rc<RefCell<ChartView>>,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace.inspection.follows_pointer() {
            return;
        }
        #[cfg(feature = "ui-restoration-probe")]
        let slot = self.workspace_plot_slot(&view);
        let Some(frame) = &mut self.workspace.interaction else {
            return;
        };
        #[cfg(feature = "ui-restoration-probe")]
        {
            frame.pointer_observation.0 += 1;
            frame.pointer_observation.1 =
                Some((slot, [f32::from(position.x), f32::from(position.y)]));
        }
        frame.last_pointer = Some((view.clone(), position));
        frame.pointer = Some((view, position));
        if frame.pointer_pending {
            return;
        }
        frame.pointer_pending = true;
        let identity = frame.revision.clone();
        let window_id = self.lock.window_id();
        let host = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = host.update(cx, |host, cx| {
                if host.lock.window_id() == window_id
                    && host
                        .workspace
                        .interaction
                        .as_ref()
                        .is_some_and(|frame| Rc::ptr_eq(&frame.revision, &identity))
                {
                    host.flush_analysis_pointer(window, cx);
                }
            });
        });
    }

    fn flush_analysis_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let frame = self.workspace.interaction.as_mut().unwrap();
        #[cfg(feature = "ui-restoration-probe")]
        {
            frame.pointer_observation.2 += 1;
        }
        frame.pointer_pending = false;
        let Some((view, position)) = frame.pointer.take() else {
            return;
        };
        if !self.workspace.inspection.follows_pointer() {
            return;
        }
        let slot = self.workspace_plot_slot(&view);
        let views = self.workspace_plot_views(slot);
        let current = self.workspace.analysis.is_some()
            && !self.lock.locked()
            && !self.workspace.split.dragging()
            && !view.borrow().is_dragging()
            && views.iter().any(|current| Rc::ptr_eq(current, &view));
        let (view, hit_changed) = if current {
            ChartView::move_group_pointer(&views, position).unwrap()
        } else {
            (view, false)
        };
        let previous_error = self.control_error.clone();
        let linked_changed = current && self.preview_inspection(slot, view, cx);
        if hit_changed || linked_changed {
            let frame = self.workspace.interaction.as_ref().unwrap();
            frame.notify_plots(cx);
            if self.control_error != previous_error {
                let host = cx.entity().downgrade();
                window.on_next_frame(move |_, cx| {
                    let _ = host.update(cx, |_, cx| cx.notify());
                });
            }
        }
    }

    pub(in crate::ui) fn cancel_analysis_pointer(&mut self) {
        if let Some(frame) = &mut self.workspace.interaction {
            frame.pointer = None;
            frame.last_pointer = None;
        }
    }

    pub(in crate::ui) fn sync_monitor_time(&self, source: &Rc<RefCell<ChartView>>) {
        if !source.borrow().is_time_plot() {
            return;
        }
        let viewport = source.borrow().saved_viewport();
        for pane in self.workspace.model.visible() {
            let views = self.workspace_plot_views(pane.slot);
            let Some(primary) = views.first() else {
                continue;
            };
            // One fit owns the pane's axes. Overlays inherit the full state,
            // rather than recomputing the same multi-dataset quantiles.
            let viewport = if views.iter().any(|view| Rc::ptr_eq(view, source)) {
                viewport
            } else if primary.borrow().shares_time_input(&source.borrow()) {
                primary.borrow_mut().sync_time_preset(viewport);
                primary.borrow().saved_viewport()
            } else {
                continue;
            };
            for view in &views {
                if Rc::ptr_eq(view, source) {
                    continue;
                }
                view.borrow_mut().restore_viewport(viewport);
            }
        }
    }

    fn sync_summary_readout(&self, cx: &mut Context<Self>) {
        if let Some(frame) = &self.workspace.interaction {
            let text = self.workspace_summary_text();
            frame.summary.update(cx, |summary, _| {
                summary.text = text;
                summary.ink = design::Palette::for_theme(self.settings.dark).muted;
                summary.dark = self.settings.dark;
                summary.english = self.settings.english;
            });
        }
    }

    pub(in crate::ui) fn workspace_summary_groups(&self) -> usize {
        self.workspace
            .analysis
            .as_ref()
            .map(|a| a.input.datasets.len())
            .or_else(|| self.workspace.latest.as_ref().map(|p| p.datasets.len()))
            .filter(|count| *count > 0)
            .unwrap_or(self.selected.len())
            .max(1)
    }

    pub(in crate::ui) fn workspace_summary_readout(&self) -> gpui::Div {
        let bounds = self.workspace.interaction.as_ref().unwrap().bounds[4].clone();
        let groups = self.workspace_summary_groups();
        summary_layout()
            .when(groups == 1, |readout| readout.flex_1())
            .when(groups > 1, |readout| readout.w_full().flex_shrink_0())
            .min_w_0()
            .relative()
            .children((0..groups).map(|_| summary_group(self.settings.english)))
            .child(
                canvas(move |actual, _, _| bounds.set(actual), |_, _, _, _| {})
                    .absolute()
                    .inset_0()
                    .size_full(),
            )
    }

    pub(in crate::ui) fn workspace_gap_readout(&self, cx: &mut Context<Self>) -> gpui::Div {
        let frame = self.workspace.interaction.as_ref().unwrap();
        let values = self.detail_gap_values();
        frame.gaps.update(cx, |gaps, cx| {
            gaps.values = values;
            cx.notify();
        });
        let bounds = frame.bounds[5].clone();
        let mask = frame.gap_mask.clone();
        div().h(px(90.0)).flex_shrink_0().child(
            canvas(
                move |actual, window, _| {
                    bounds.set(actual);
                    mask.set(Some(window.content_mask().bounds));
                },
                |_, _, _, _| {},
            )
            .size_full(),
        )
    }
}
