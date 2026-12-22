//! Startup carrier, native window chrome, and the main-window handoff.
use super::*;
use gpui::private::anyhow::{anyhow, bail};
use gpui::{App, Div, FocusHandle, Stateful, WindowHandle};
use windows::Win32::{
    Foundation::{E_INVALIDARG, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{
        Dwm::*,
        Gdi::{ClientToScreen, ScreenToClient},
    },
    UI::{
        HiDpi::GetDpiForWindow,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

pub(super) const CAPTION_HEIGHT: f32 = 44.0;
pub(super) const RESIZE_BORDER: f32 = 6.0;
const SUBCLASS_ID: usize = 0x4353594e;
mod caption;

pub(super) fn hwnd(window: &Window) -> HWND {
    // CaptureLock already validates the platform handle without retaining a lock.
    HWND(
        crate::capture_lock::CaptureLock::for_window(window)
            .expect("Windows shell handle")
            .window_id() as *mut _,
    )
}

unsafe extern "system" fn chrome_proc(
    handle: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    reference: usize,
) -> LRESULT {
    if message == WM_WINDOWPOSCHANGING && reference != 0 {
        let position = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
        if !position.flags.contains(SWP_NOMOVE)
            && let Some(origin) = unsafe { &mut *(reference as *mut Option<POINT>) }.take()
        {
            // GPUI splits vertical frame insets evenly when placing a window.
            // Align using the measured top inset before Windows shows this HWND.
            position.x = origin.x;
            position.y = origin.y;
        }
    }
    if message == WM_NCDESTROY {
        let _ = unsafe { RemoveWindowSubclass(handle, Some(chrome_proc), id) };
        if reference != 0 {
            drop(unsafe { Box::from_raw(reference as *mut Option<POINT>) });
        }
    }
    let original = unsafe { DefSubclassProc(handle, message, wparam, lparam) };
    if message != WM_NCHITTEST
        || unsafe { IsZoomed(handle) }.as_bool()
        || unsafe { GetWindowLongPtrW(handle, GWL_STYLE) } as u32 & WS_THICKFRAME.0 == 0
    {
        return original;
    }
    let mut rect = RECT::default();
    let mut point = POINT {
        x: lparam.0 as i16 as i32,
        y: (lparam.0 >> 16) as i16 as i32,
    };
    if unsafe { GetClientRect(handle, &mut rect) }.is_err()
        || !unsafe { ScreenToClient(handle, &mut point) }.as_bool()
    {
        return original;
    }
    let border = (RESIZE_BORDER * unsafe { GetDpiForWindow(handle) } as f32 / 96.0).round() as i32;
    let left = point.x < border;
    let right = point.x >= rect.right - border;
    let top = point.y < border;
    let bottom = point.y >= rect.bottom - border;
    let edge = match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, _, _, _) => HTLEFT,
        (_, true, _, _) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCLIENT,
    };
    if edge != HTCLIENT {
        return LRESULT(edge as isize);
    }
    if matches!(
        original.0 as u32,
        HTLEFT | HTRIGHT | HTTOP | HTBOTTOM | HTTOPLEFT | HTTOPRIGHT | HTBOTTOMLEFT | HTBOTTOMRIGHT
    ) {
        LRESULT(HTCLIENT as isize)
    } else {
        original
    }
}

pub(super) fn install_window_chrome(window: &Window) -> gpui::Result<()> {
    if !unsafe { SetWindowSubclass(hwnd(window), Some(chrome_proc), SUBCLASS_ID, 0) }.as_bool() {
        bail!("could not install the native window chrome");
    }
    caption::install(hwnd(window))
}

fn align_initial_client_origin(window: &Window, origin: POINT) -> gpui::Result<()> {
    let handle = hwnd(window);
    let mut outer = RECT::default();
    let mut client = POINT::default();
    unsafe { GetWindowRect(handle, &mut outer) }?;
    if !unsafe { ClientToScreen(handle, &mut client) }.as_bool() {
        bail!("could not measure the main window client origin");
    }
    let pending = Box::new(Some(POINT {
        x: origin.x - (client.x - outer.left),
        y: origin.y - (client.y - outer.top),
    }));
    let reference = Box::into_raw(pending);
    if !unsafe { SetWindowSubclass(handle, Some(chrome_proc), SUBCLASS_ID, reference as usize) }
        .as_bool()
    {
        drop(unsafe { Box::from_raw(reference) });
        bail!("could not align the startup handoff client origin");
    }
    // The subclass consumes the position once; WM_NCDESTROY releases its state.
    Ok(())
}

pub(super) fn toggle_maximize(window: &Window) {
    let command = if unsafe { IsZoomed(hwnd(window)) }.as_bool() {
        SW_RESTORE
    } else {
        SW_MAXIMIZE
    };
    let _ = unsafe { ShowWindowAsync(hwnd(window), command) };
}

pub(super) fn main_options(bounds: Bounds<gpui::Pixels>) -> WindowOptions {
    WindowOptions {
        show: false,
        titlebar: Some(TitlebarOptions {
            title: Some("ClickSync".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(MIN_WIDTH as f32), px(MIN_HEIGHT as f32))),
        ..Default::default()
    }
}

fn set_system_transitions_disabled(handle: HWND, disabled: bool) -> gpui::Result<()> {
    // The startup curtain already owns the handoff animation. DWM's normal
    // window show animation would scale/fade that same curtain a second time.
    let disabled = i32::from(disabled);
    unsafe {
        DwmSetWindowAttribute(
            handle,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disabled as *const _ as _,
            std::mem::size_of_val(&disabled) as u32,
        )?;
    }
    Ok(())
}

fn configure_startup_chrome(handle: HWND) -> gpui::Result<()> {
    // Transparent client pixels do not suppress DWM's rectangular frame/shadow.
    unsafe {
        DwmSetWindowAttribute(
            handle,
            DWMWA_NCRENDERING_POLICY,
            &DWMNCRP_DISABLED as *const _ as _,
            std::mem::size_of_val(&DWMNCRP_DISABLED) as u32,
        )?;
    }
    for (attribute, value) in [
        (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0 as u32),
        (DWMWA_BORDER_COLOR, 0xffff_fffe_u32), // DWMWA_COLOR_NONE
    ] {
        let result = unsafe {
            DwmSetWindowAttribute(
                handle,
                attribute,
                &value as *const _ as _,
                std::mem::size_of_val(&value) as u32,
            )
        };
        // Windows 10 has no corner/border-color attributes; NC rendering above
        // already removes its frame. Propagate other failures.
        if let Err(error) = result
            && error.code() != E_INVALIDARG
        {
            return Err(error.into());
        }
    }
    Ok(())
}

pub(super) struct StartupShell {
    pub runtime: Option<Rc<RefCell<runtime::AppRuntime>>>,
    settings: Settings,
    preference_edits: [bool; 2],
    startup_files: Option<crate::product_files::FileWorker>,
    pending_page: Option<Page>,
    pub main: Option<WindowHandle<GpuiHost>>,
    outcome: Arc<Mutex<WindowSmokeReport>>,
    error: Option<String>,
    focus: FocusHandle,
    pub transferring: bool,
    pub menu: navigation::Motion,
}

pub(super) fn open_startup(
    bounds: Bounds<gpui::Pixels>,
    outcome: Arc<Mutex<WindowSmokeReport>>,
    cx: &mut App,
) -> gpui::Result<WindowHandle<StartupShell>> {
    open_startup_with(bounds, outcome, cx, |settings| {
        runtime::StartupServices::new_with_settings(true, settings)
    })
}

fn open_startup_with(
    bounds: Bounds<gpui::Pixels>,
    outcome: Arc<Mutex<WindowSmokeReport>>,
    cx: &mut App,
    initialize: impl FnOnce(Settings) -> runtime::StartupServices + Send + 'static,
) -> gpui::Result<WindowHandle<StartupShell>> {
    let opened = cx.open_window(
        WindowOptions {
            show: false,
            titlebar: None,
            kind: gpui::WindowKind::PopUp,
            is_resizable: false,
            is_minimizable: false,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            let shell = cx.new(|cx| StartupShell {
                runtime: None,
                settings: Settings::default(),
                preference_edits: [false; 2],
                startup_files: None,
                pending_page: None,
                main: None,
                outcome,
                error: None,
                focus: cx.focus_handle(),
                transferring: false,
                menu: navigation::Motion::new(true),
            });
            shell.read(cx).focus.focus(window);
            unsafe {
                SetWindowPos(
                    hwnd(window),
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE,
                )
            }
            .ok();
            shell
        },
    )?;
    opened.update(cx, |_, window, _| {
        configure_startup_chrome(hwnd(window))?;
        install_window_chrome(window)?;
        Ok::<_, gpui::private::anyhow::Error>(())
    })??;
    // Load the small preference snapshot off-thread before the carrier is shown,
    // so its first visible frame never flashes the default theme or language.
    let background = cx.background_executor();
    let initialize_background = background.clone();
    let preload = background.spawn(async move {
        let settings = Settings::load();
        let files = crate::product_files::FileWorker::spawn();
        (settings, files)
    });
    cx.spawn(async move |cx| {
        let (settings, startup_files) = preload.await;
        let service_settings = settings.clone();
        let initialize = initialize_background.spawn(async move { initialize(service_settings) });
        if opened
            .update(cx, move |shell, window, _| {
                shell.settings = settings;
                shell.startup_files = Some(startup_files);
                window.activate_window();
            })
            .is_err()
        {
            return;
        }
        let services = initialize.await;
        let _ = opened.update(cx, move |shell, window, cx| {
            let startup_files = shell
                .startup_files
                .take()
                .expect("startup file worker remains owned until runtime handoff");
            let (runtime, error) =
                runtime::AppRuntime::from_services_with_files(services, startup_files);
            let settings = merge_startup_preferences(
                runtime.borrow().settings.clone(),
                &shell.settings,
                shell.preference_edits,
            );
            runtime
                .borrow_mut()
                .update_settings(settings.clone(), shell.preference_edits.contains(&true));
            shell.settings = settings;
            shell.error = error;
            let quit_runtime = runtime.clone();
            let outcome = shell.outcome.clone();
            gpui::App::on_app_quit(cx, move |_| {
                if let Err(error) = quit_runtime.borrow_mut().shutdown() {
                    outcome_error(&outcome, error);
                }
                std::future::ready(())
            })
            .detach();
            runtime::AppRuntime::start_driver(&runtime, cx);
            shell.runtime = Some(runtime);
            if let Some(page) = shell.pending_page.take() {
                shell.handoff(page, window, cx);
            }
            cx.notify();
        });
    })
    .detach();
    Ok(opened)
}

#[cfg(feature = "ui-restoration-probe")]
pub(super) mod startup_probe;

fn handoff_wait_expired(
    foreground_since: &mut Option<std::time::Instant>,
    now: std::time::Instant,
    foreground: bool,
) -> bool {
    if !foreground {
        *foreground_since = None;
        return false;
    }
    now.saturating_duration_since(*foreground_since.get_or_insert(now)) >= Duration::from_secs(5)
}

fn merge_startup_preferences(
    mut settings: Settings,
    edited: &Settings,
    preference_edits: [bool; 2],
) -> Settings {
    if preference_edits[0] {
        settings.english = edited.english;
    }
    if preference_edits[1] {
        settings.dark = edited.dark;
    }
    settings
}

impl StartupShell {
    pub fn handoff(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.transferring || !self.menu.accepts_input() {
            return;
        }
        let Some(runtime) = self.runtime.clone() else {
            self.pending_page = Some(page);
            cx.notify();
            return;
        };
        let mut client_origin = POINT::default();
        if !unsafe { ClientToScreen(hwnd(window), &mut client_origin) }.as_bool() {
            let error = "could not measure the startup window client origin";
            self.error = Some(error.into());
            outcome_error(&self.outcome, error.into());
            cx.notify();
            return;
        }
        self.menu.close(Some(page));
        self.menu.hold_for_handoff();
        let menu = self.menu.transfer_to_main();
        self.transferring = true;
        let outcome = self.outcome.clone();
        let error = self.error.clone();
        let opened = cx.open_window(main_options(window.bounds()), move |window, cx| {
            let host = cx.new(|cx| {
                cx.observe_window_bounds(window, |host: &mut GpuiHost, window, cx| {
                    host.bounds_changed(window);
                    cx.notify();
                })
                .detach();
                cx.observe_window_activation(window, |host: &mut GpuiHost, window, cx| {
                    host.activation_changed(window);
                    cx.notify();
                })
                .detach();
                cx.on_app_quit(|host: &mut GpuiHost, _| {
                    host.shutdown();
                    std::future::ready(())
                })
                .detach();
                let mut host = GpuiHost::with_runtime(
                    window,
                    outcome.clone(),
                    None,
                    true,
                    runtime.clone(),
                    error,
                    cx,
                );
                host.custom_chrome = true;
                host.page = page;
                host.menu = menu;
                host.focus.focus(window);
                host
            });
            if let Err(error) = install_window_chrome(window) {
                outcome_error(&outcome, error.to_string());
            }
            runtime::AppRuntime::bind_driver(&runtime, window, &host, cx);
            GpuiHost::bind_main_close(window, &host, cx);
            host
        });
        let opened = opened.and_then(|main| {
            main.update(cx, |_, window, _| {
                let configured = set_system_transitions_disabled(hwnd(window), true)
                    .and_then(|_| align_initial_client_origin(window, client_origin));
                if configured.is_ok() {
                    window.activate_window();
                } else {
                    window.remove_window();
                }
                configured
            })??;
            Ok(main)
        });
        let main = match opened {
            Ok(main) => main,
            Err(error) => {
                self.transferring = false;
                self.menu.show(self.menu.brand.clone());
                self.error = Some(error.to_string());
                outcome_error(&self.outcome, error.to_string());
                cx.notify();
                return;
            }
        };
        self.main = Some(main);
        let startup = window.window_handle();
        let outcome = self.outcome.clone();
        window
            .spawn(cx, async move |cx| {
                let transition: gpui::Result<()> = async {
                    let mut foreground_since = None;
                    let mut frame: Option<Rc<runtime::FrameWake>> = None;
                    loop {
                        let state = main.update(cx, |host, window, _| {
                            host.focus.focus(window);
                            (
                                window.is_window_active(),
                                unsafe { GetForegroundWindow() } == hwnd(window),
                                window.windows_presentation_count(),
                            )
                        })?;
                        // Another app may own foreground; that must not turn a ready handoff into quit.
                        if state.2 > 0 {
                            main.update(cx, |host, window, cx| {
                                set_system_transitions_disabled(hwnd(window), false)?;
                                host.menu.resume_handoff(std::time::Instant::now());
                                cx.notify();
                                Ok::<_, gpui::private::anyhow::Error>(())
                            })??;
                            startup.update(cx, |_, window, _| window.remove_window())?;
                            return Ok(());
                        }
                        if handoff_wait_expired(
                            &mut foreground_since,
                            std::time::Instant::now(),
                            state.1,
                        ) {
                            return Err(anyhow!(
                                "startup-to-main handoff timed out: active={}, foreground={}, presentations={}",
                                state.0, state.1, state.2
                            ));
                        }
                        if state.1 || frame.is_none() {
                            // Observe a submitted frame at the next display callback instead
                            // of adding an unconditional 20 ms handoff polling delay. Keep
                            // one waiter across fallback timeouts, including minimization.
                            // The first activation is asynchronous: do not impose the
                            // background wait before the new window's first display tick.
                            let wake = main.update(cx, |_, window, _| {
                                let wake = frame
                                    .get_or_insert_with(|| runtime::FrameWake::next(window));
                                if wake.is_ready() {
                                    *wake = runtime::FrameWake::next(window);
                                }
                                wake.clone()
                            })?;
                            wake.wait().await;
                        } else {
                            Timer::after(Duration::from_millis(100)).await;
                        }
                    }
                }
                .await;
                if let Err(error) = transition {
                    outcome_error(&outcome, error.to_string());
                    let _ = cx.update(|_, cx| cx.quit());
                }
            })
            .detach();
    }
}

impl StartupShell {
    fn menu_action(
        &mut self,
        action: navigation::Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            navigation::Action::Close => self.handoff(Page::Polling, window, cx),
            navigation::Action::Select(page) => self.handoff(page, window, cx),
            navigation::Action::Language | navigation::Action::Theme
                if self.menu.accepts_input() =>
            {
                if matches!(action, navigation::Action::Language) {
                    self.settings.english = !self.settings.english;
                    self.preference_edits[0] = true;
                } else {
                    self.settings.dark = !self.settings.dark;
                    self.preference_edits[1] = true;
                }
                if let Some(runtime) = &self.runtime {
                    runtime
                        .borrow_mut()
                        .update_settings(self.settings.clone(), true);
                }
            }
            navigation::Action::Github if self.menu.accepts_input() => {
                cx.open_url("https://github.com/Nuitfanee/ClickSyncMouseTester")
            }
            navigation::Action::Hover(index, hovered) => self.menu.entry_hover(index, hovered),
            // Press is feedback, not a committed navigation. Constructing the
            // main HWND here stalls the input dispatch and also selects a page
            // when the user releases outside the row to cancel the click.
            navigation::Action::Press(page) => self.menu.pressed = page,
            navigation::Action::HeaderHover(index, hovered) => {
                self.menu.header_hover(index, hovered)
            }
            navigation::Action::Pointer(position) => self.menu.pointer(position),
            _ => {}
        }
        cx.notify();
    }
}

impl Drop for StartupShell {
    fn drop(&mut self) {
        if self.runtime.is_some() || !self.preference_edits.contains(&true) {
            return;
        }
        if let Some(mut files) = self.startup_files.take()
            && let Err(error) = files.finish(Some(self.settings.clone()))
        {
            outcome_error(&self.outcome, error);
        }
    }
}

#[cfg(test)]
mod startup_preferences_tests {
    use super::*;
    use crate::product::performance_layout::{ChartLayoutMode, PerformanceLayout, PlotSpec};

    #[test]
    fn theme_edit_merges_into_loaded_settings_without_overwriting_other_preferences() {
        let loaded = Settings {
            english: false,
            dark: false,
            cpi: 1600,
            monitor_metrics: vec![0, 5, 7],
            performance_dual: true,
            performance_layout: PerformanceLayout {
                mode: ChartLayoutMode::DualStacked,
                upper: PlotSpec::ordinary(7),
                lower: PlotSpec::ordinary(5),
                split_ratio: 0.65,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut edited = loaded.clone();
        edited.dark = true;

        let merged = merge_startup_preferences(loaded.clone(), &edited, [false, true]);

        assert!(merged.dark, "the explicit theme edit must be retained");
        assert_eq!(merged.english, loaded.english);
        assert_eq!(merged.cpi, loaded.cpi);
        assert_eq!(merged.monitor_metrics, loaded.monitor_metrics);
        assert_eq!(merged.performance_dual, loaded.performance_dual);
        assert_eq!(merged.performance_layout, loaded.performance_layout);
    }
}

impl Render for StartupShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.settings.clone();
        let bounds = window.viewport_size();
        let geometry = navigation::geometry(f32::from(bounds.width), f32::from(bounds.height));
        let opening = self.menu.phase == navigation::Phase::Opening;
        if self
            .menu
            .update(std::time::Instant::now(), geometry, &settings)
        {
            window.request_animation_frame();
        }
        if opening && self.menu.interactive() {
            let _ = unsafe {
                SetWindowPos(
                    hwnd(window),
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
        }
        div()
            .id("startup-root")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(
                cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                    if !event.is_held && event.keystroke.key == "enter" && shell.menu.interactive()
                    {
                        shell.handoff(Page::Polling, window, cx);
                    }
                    cx.stop_propagation();
                }),
            )
            .child(navigation::menu(
                &self.menu,
                &settings,
                Page::Polling,
                geometry,
                Self::menu_action,
                cx,
            ))
            .when(self.runtime.is_none(), |element| {
                element.child(div().absolute().bottom(px(20.0)).left(px(24.0)).child(
                    if settings.english {
                        "Preparing devices…"
                    } else {
                        "正在准备设备…"
                    },
                ))
            })
            .when_some(self.error.clone(), |element, error| element.child(error))
    }
}

pub(super) fn frame(
    content: Stateful<Div>,
    host: &GpuiHost,
    window: &Window,
    cx: &mut Context<GpuiHost>,
) -> Stateful<Div> {
    let palette = design::Palette::for_theme(host.settings.dark);
    let navigation_toggle_enabled = host.can_navigate();
    let button = |id: &'static str, label: &'static str, width: f32| {
        div()
            .id(id)
            .w(px(width))
            .h(px(CAPTION_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |style| {
                if id == "window-close" {
                    style.bg(rgb(0xc42b3b)).text_color(rgb(0xffffff))
                } else {
                    style.bg(rgb(palette.hover))
                }
            })
            .active(|style| style.opacity(0.75))
            .when(id.starts_with("window-"), |button| {
                button.child(design::window_icon(label).text_color(rgb(palette.text)))
            })
            .when(!id.starts_with("window-"), |button| button.child(label))
    };
    let navigation_toggle = div()
        .id("navigation-toggle")
        .w(px(48.0))
        .h(px(CAPTION_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .when(navigation_toggle_enabled, |toggle| {
            toggle
                .cursor_pointer()
                .window_control_area(gpui::WindowControlArea::Client)
                .hover(move |style| style.bg(rgb(palette.hover)))
                .active(|style| style.opacity(0.65))
        })
        .when(!navigation_toggle_enabled, |toggle| toggle.opacity(0.25))
        .on_click(cx.listener(|host, _, window, cx| {
            if host.can_navigate() {
                if host.edit.is_some() {
                    host.commit_edit(cx);
                    host.edit = None;
                }
                host.open_menu();
                host.focus.focus(window);
            }
            cx.stop_propagation();
            cx.notify();
        }))
        .child(
            gpui::svg()
                .path("icons/menu.svg")
                .size(px(20.0))
                .text_color(rgb(palette.accent)),
        );
    let header = div()
        .id("window-caption")
        .flex()
        .w_full()
        .h(px(CAPTION_HEIGHT))
        .flex_shrink_0()
        .border_b_1()
        .border_color(rgb(palette.hairline))
        .child(navigation_toggle)
        .child(
            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .gap(px(18.0))
                .px(px(18.0))
                .window_control_area(gpui::WindowControlArea::Drag)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_color(rgb(palette.muted))
                                .font_family(design::DISPLAY_FONT)
                                .text_size(px(11.0))
                                .child(concat!("BY NUITFANEE v", env!("CARGO_PKG_VERSION"))),
                        )
                        .child(
                            div()
                                .id("header-github")
                                .size(px(28.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(design::radius(design::RADIUS_COMPACT))
                                .cursor_pointer()
                                .window_control_area(gpui::WindowControlArea::Client)
                                .hover(move |style| style.bg(rgb(palette.hover)))
                                .active(|style| style.opacity(0.78))
                                .on_click(|_, _, cx| {
                                    cx.open_url(
                                        "https://github.com/Nuitfanee/ClickSyncMouseTester",
                                    );
                                    cx.stop_propagation();
                                })
                                .child(
                                    gpui::svg()
                                        .path("brand/github.svg")
                                        .size(px(18.0))
                                        .text_color(rgb(palette.text)),
                                ),
                        ),
                ),
        )
        .child(
            button(
                "header-language",
                if host.settings.english {
                    "EN / 简中"
                } else {
                    "简中 / EN"
                },
                105.0,
            )
            .on_click(cx.listener(|host, _, _, cx| {
                host.settings.english = !host.settings.english;
                host.save_settings();
                cx.notify();
            })),
        )
        .child(
            button(
                "header-theme",
                if host.settings.dark {
                    host.text("深色 / 浅色", "DARK / LIGHT")
                } else {
                    host.text("浅色 / 深色", "LIGHT / DARK")
                },
                132.0,
            )
            .on_click(cx.listener(|host, _, _, cx| {
                host.settings.dark = !host.settings.dark;
                host.save_settings();
                cx.notify();
            })),
        )
        .child(
            button("window-minimize", "−", 40.0).on_click(|_, window, _| window.minimize_window()),
        )
        .child(
            button(
                "window-maximize",
                if window.is_maximized() { "▢" } else { "□" },
                40.0,
            )
            .on_click(|_, window, _| toggle_maximize(window)),
        )
        .child(
            button("window-close", "×", 44.0).on_click(cx.listener(|host, _, window, cx| {
                host.close_performance_child(cx);
                host.shutdown();
                window.remove_window();
            })),
        );
    let mut root = div()
        .id("product-root")
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .bg(rgb(palette.background))
        .text_color(rgb(palette.text))
        .font(design::ui_font())
        .text_size(px(12.0))
        .track_focus(&host.focus)
        .on_key_down(cx.listener(|host, event, window, cx| host.keyboard(event, window, cx)))
        .child(header)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(content),
        );
    if host.menu.visible() {
        let bounds = window.viewport_size();
        let geometry = navigation::geometry(f32::from(bounds.width), f32::from(bounds.height));
        root = root.child(navigation::menu(
            &host.menu,
            &host.settings,
            host.page,
            geometry,
            GpuiHost::menu_action,
            cx,
        ));
    }
    root
}

#[cfg(test)]
mod handoff_tests {
    use super::*;

    #[test]
    fn foreground_deadline_does_not_treat_background_or_minimized_time_as_failure() {
        let now = std::time::Instant::now();
        let mut since = None;
        assert!(!handoff_wait_expired(&mut since, now, true));
        assert!(!handoff_wait_expired(
            &mut since,
            now + Duration::from_secs(4),
            true
        ));
        assert!(!handoff_wait_expired(
            &mut since,
            now + Duration::from_secs(60),
            false
        ));
        assert!(!handoff_wait_expired(
            &mut since,
            now + Duration::from_secs(120),
            true
        ));
        assert!(!handoff_wait_expired(
            &mut since,
            now + Duration::from_secs(124),
            true
        ));
        assert!(handoff_wait_expired(
            &mut since,
            now + Duration::from_secs(125),
            true
        ));
    }
}
