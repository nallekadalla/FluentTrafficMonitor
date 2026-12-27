#![windows_subsystem = "windows"]

mod autostart;
mod config;
mod history;
mod monitor;
mod render;
mod settings_wnd;
mod taskbar_wnd;
mod theme;
mod tray;
mod widget_wnd;

use crate::config::AppConfig;
use crate::history::HistoryStore;
use crate::monitor::SystemMonitor;
use crate::render::GfxContext;
use crate::settings_wnd::{HitAction, SettingsPage, SettingsPopup};
use crate::taskbar_wnd::TaskbarOverlay;
use crate::theme::{apply_dwm_glass, resolve_is_dark, ThemePalette};
use crate::tray::{TrayIcon, WM_TRAY_ICON};
use crate::widget_wnd::{WidgetHover, WidgetView};

use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, MonitorFromWindow, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW,
    GetWindowRect, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetCursor, SetTimer, SetWindowPos, TranslateMessage, CS_DBLCLKS,
    HTCLIENT, IDC_ARROW, IDC_HAND, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, WA_INACTIVE,
    WM_ACTIVATE, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WM_USER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
const WM_CAPTURECHANGED: u32 = 0x0215;

const TIMER_MONITOR: usize = 1;
const TIMER_ANIM: usize = 2;
const WM_OPEN_SETTINGS: u32 = WM_USER + 42;
const WIDGET_CLASS: &str = "FluentTM_WidgetClass";
const SETTINGS_CLASS: &str = "FluentTM_SettingsClass";
const TASKBAR_CLASS: &str = "FluentTM_TaskbarClass";

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

struct AppState {
    cfg: AppConfig,
    history: HistoryStore,
    monitor: SystemMonitor,
    gfx: GfxContext,
    widget: WidgetView,
    settings: SettingsPopup,
    taskbar: TaskbarOverlay,
    tray: TrayIcon,
    wm_taskbar_created: u32,

    // Smooth theme cross-fade
    is_dark: bool,
    pal_from: ThemePalette,
    pal_to: ThemePalette,
    theme_t: f32,

    // Interaction state
    dragging: bool,
    drag_start_cursor: POINT,
    drag_start_win: POINT,
    drag_moved: bool,
    taskbar_hovered: bool,
    anim_timer_active: bool,
    last_anim_tick: Instant,
    settings_just_opened_at: Instant,
    settings_closed_at: Instant,
    exiting: bool,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

impl AppState {
    fn current_palette(&self) -> ThemePalette {
        ThemePalette::lerp(self.pal_from, self.pal_to, self.theme_t)
    }

    fn dpi_scale_of(hwnd: HWND) -> f32 {
        unsafe {
            let dpi = GetDpiForWindow(hwnd);
            if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
        }
    }

    fn ensure_anim_timer(&mut self) {
        if !self.anim_timer_active {
            self.last_anim_tick = Instant::now();
            unsafe {
                let _ = SetTimer(self.widget.hwnd, TIMER_ANIM, 16, None);
            }
            self.anim_timer_active = true;
        }
    }

    fn stop_anim_timer(&mut self) {
        if self.anim_timer_active {
            unsafe {
                let _ = KillTimer(self.widget.hwnd, TIMER_ANIM);
            }
            self.anim_timer_active = false;
        }
    }

    fn update_theme_target(&mut self, immediate: bool) {
        let next_dark = resolve_is_dark(self.cfg.theme_mode);
        let cur_pal = self.current_palette();
        let next_pal = ThemePalette::build(next_dark, self.cfg.accent_index);
        self.is_dark = next_dark;
        if immediate {
            self.pal_from = next_pal;
            self.pal_to = next_pal;
            self.theme_t = 1.0;
        } else {
            self.pal_from = cur_pal;
            self.pal_to = next_pal;
            self.theme_t = 0.0;
            self.ensure_anim_timer();
        }
        apply_dwm_glass(self.widget.hwnd, next_dark, self.cfg.backdrop_mode, self.cfg.opacity_percent);
        if self.settings.visible {
            apply_dwm_glass(self.settings.hwnd, next_dark, self.cfg.backdrop_mode, self.cfg.opacity_percent);
        }
    }

    fn restart_monitor_timer(&self) {
        unsafe {
            let _ = KillTimer(self.widget.hwnd, TIMER_MONITOR);
            let _ = SetTimer(self.widget.hwnd, TIMER_MONITOR, self.cfg.refresh_ms, None);
        }
    }

    fn needs_gpu_poll(&self) -> bool {
        self.cfg.show_gpu
            || (self.settings.visible
                && matches!(
                    self.settings.page,
                    SettingsPage::SystemInfo | SettingsPage::DisplayItems
                ))
    }

    fn render_widget_and_settings(&mut self) {
        let pal = self.current_palette();
        let dpi_w = Self::dpi_scale_of(self.widget.hwnd);
        if self.cfg.show_widget {
            self.widget.render(&self.gfx, &self.cfg, &self.monitor.snapshot, &pal, dpi_w);
        }
        if self.settings.visible {
            let dpi_s = Self::dpi_scale_of(self.settings.hwnd);
            self.settings.render(
                &self.gfx,
                &self.cfg,
                &self.monitor.snapshot,
                &self.history,
                &pal,
                dpi_s,
            );
        }
    }

    fn render_all(&mut self) {
        self.render_widget_and_settings();
        if self.cfg.taskbar_enabled {
            let dpi_t = Self::dpi_scale_of(self.widget.hwnd);
            self.taskbar.render(
                &self.gfx,
                &self.cfg,
                &self.monitor.snapshot,
                dpi_t,
                self.taskbar_hovered,
            );
        }
    }

    fn update_tray_tooltip(&mut self) {
        if !self.cfg.show_tray_icon {
            return;
        }
        let s = &self.monitor.snapshot;
        let tip = format!(
            "Fluent Traffic Monitor\n↑ {}   ↓ {}\nCPU {:.0}%  ·  RAM {:.0}%",
            self.cfg.format_speed(s.up_bps),
            self.cfg.format_speed(s.down_bps),
            s.cpu_percent,
            s.ram_percent
        );
        self.tray.update_tooltip(&tip);
    }

    fn open_settings(&mut self, anchor: Option<HWND>, cursor: Option<POINT>, page: SettingsPage) {
        let dpi = Self::dpi_scale_of(anchor.unwrap_or(self.widget.hwnd));
        let count = self.monitor.snapshot.adapters.len();
        self.settings.open_near(anchor, cursor, &self.cfg, self.is_dark, count, dpi, page);
        self.settings_just_opened_at = Instant::now();
        let pal = self.current_palette();
        self.settings.render(
            &self.gfx,
            &self.cfg,
            &self.monitor.snapshot,
            &self.history,
            &pal,
            dpi,
        );
    }

    fn handle_settings_action(&mut self, action: HitAction) {
        match action {
            HitAction::None => {}
            HitAction::Close => {
                self.settings.close();
                return;
            }
            HitAction::Back => {
                self.settings.navigate(SettingsPage::Root, self.monitor.snapshot.adapters.len());
                self.ensure_anim_timer();
            }
            HitAction::OpenPage(p) => {
                self.settings.navigate(p, self.monitor.snapshot.adapters.len());
                self.ensure_anim_timer();
            }
            HitAction::SetTheme(m) => {
                self.cfg.theme_mode = m;
                self.cfg.save();
                self.update_theme_target(false);
            }
            HitAction::SetLayout(l) => {
                self.cfg.layout_mode = l;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
            }
            HitAction::SetBackdrop(b) => {
                self.cfg.backdrop_mode = b;
                self.cfg.save();
                apply_dwm_glass(self.widget.hwnd, self.is_dark, b, self.cfg.opacity_percent);
                apply_dwm_glass(self.settings.hwnd, self.is_dark, b, self.cfg.opacity_percent);
            }
            HitAction::SetAccent(idx) => {
                self.cfg.accent_index = idx;
                self.cfg.save();
                self.update_theme_target(false);
            }
            HitAction::SetOpacity(op) => {
                self.cfg.opacity_percent = op;
                self.cfg.save();
                apply_dwm_glass(self.widget.hwnd, self.is_dark, self.cfg.backdrop_mode, op);
                apply_dwm_glass(self.settings.hwnd, self.is_dark, self.cfg.backdrop_mode, op);
            }
            HitAction::ToggleAlwaysOnTop => {
                self.cfg.always_on_top = !self.cfg.always_on_top;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::ToggleLockPosition => {
                self.cfg.lock_position = !self.cfg.lock_position;
                self.cfg.save();
                self.ensure_anim_timer();
            }
            HitAction::ToggleShowSparkline => {
                self.cfg.show_sparkline = !self.cfg.show_sparkline;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::ToggleClickThrough => {
                self.cfg.click_through = !self.cfg.click_through;
                // Prevent locking the user out with no clickable surface
                if self.cfg.click_through && !self.cfg.show_tray_icon && !self.cfg.taskbar_enabled {
                    self.cfg.show_tray_icon = true;
                    let s = &self.monitor.snapshot;
                    self.tray.show(&format!(
                        "Fluent Traffic Monitor\n↑ {}  ↓ {}",
                        self.cfg.format_speed(s.up_bps),
                        self.cfg.format_speed(s.down_bps)
                    ));
                }
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::SelectAdapter(id) => {
                self.cfg.selected_adapter = id;
                self.cfg.save();
                let poll_gpu = self.needs_gpu_poll();
                let (du, dd) = self.monitor.sample(&self.cfg.selected_adapter, poll_gpu);
                self.history.add_delta(du, dd);
            }
            HitAction::ToggleShowNet => {
                self.cfg.show_net = !self.cfg.show_net;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::ToggleShowCpu => {
                self.cfg.show_cpu = !self.cfg.show_cpu;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::ToggleShowCpuFreq => {
                self.cfg.show_cpu_freq = !self.cfg.show_cpu_freq;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::ToggleShowRam => {
                self.cfg.show_ram = !self.cfg.show_ram;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::ToggleShowGpu => {
                self.cfg.show_gpu = !self.cfg.show_gpu;
                self.cfg.save();
                if self.cfg.show_gpu {
                    let _ = self.monitor.sample(&self.cfg.selected_adapter, true);
                }
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::ToggleShowDisk => {
                self.cfg.show_disk = !self.cfg.show_disk;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::SetSpeedUnit(u) => {
                self.cfg.speed_unit = u;
                self.cfg.save();
            }
            HitAction::SetSpeedPrecision(p) => {
                self.cfg.speed_precision = p;
                self.cfg.save();
            }
            HitAction::SetRefreshMs(ms) => {
                self.cfg.refresh_ms = ms;
                self.cfg.save();
                self.restart_monitor_timer();
            }
            HitAction::ToggleCompactLabels => {
                self.cfg.compact_labels = !self.cfg.compact_labels;
                self.cfg.save();
                self.ensure_anim_timer();
            }
            HitAction::ToggleSessionTotal => {
                self.cfg.show_session_total = !self.cfg.show_session_total;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                self.ensure_anim_timer();
            }
            HitAction::ToggleTaskbar => {
                if self.cfg.taskbar_enabled && self.cfg.click_through && !self.cfg.show_tray_icon {
                    // Keep taskbar clickable while widget is click-through and tray is hidden
                } else {
                    self.cfg.taskbar_enabled = !self.cfg.taskbar_enabled;
                    self.cfg.save();
                    let dpi = Self::dpi_scale_of(self.widget.hwnd);
                    self.taskbar.set_visible(self.cfg.taskbar_enabled, &self.cfg, dpi);
                    self.ensure_anim_timer();
                }
            }
            HitAction::ToggleTaskbarCpuRam => {
                self.cfg.taskbar_show_cpu_ram = !self.cfg.taskbar_show_cpu_ram;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.taskbar.reposition(true, &self.cfg, dpi);
                self.ensure_anim_timer();
            }
            HitAction::SetTaskbarAlign(al) => {
                self.cfg.taskbar_align = al;
                self.cfg.save();
                let dpi = Self::dpi_scale_of(self.widget.hwnd);
                self.taskbar.reposition(true, &self.cfg, dpi);
            }
            HitAction::ToggleShowWidget => {
                if !self.cfg.show_widget || self.cfg.taskbar_enabled || self.cfg.show_tray_icon {
                    self.cfg.show_widget = !self.cfg.show_widget;
                    self.cfg.save();
                    let dpi = Self::dpi_scale_of(self.widget.hwnd);
                    self.widget.sync_window_props(&self.cfg, self.is_dark, dpi);
                    self.ensure_anim_timer();
                }
            }
            HitAction::ToggleShowTray => {
                let can_hide = (self.cfg.show_widget && !self.cfg.click_through) || self.cfg.taskbar_enabled;
                if !self.cfg.show_tray_icon || can_hide {
                    self.cfg.show_tray_icon = !self.cfg.show_tray_icon;
                    self.cfg.save();
                    if self.cfg.show_tray_icon {
                        let s = &self.monitor.snapshot;
                        self.tray.show(&format!(
                            "Fluent Traffic Monitor\n↑ {}  ↓ {}",
                            self.cfg.format_speed(s.up_bps),
                            self.cfg.format_speed(s.down_bps)
                        ));
                    } else {
                        self.tray.hide();
                    }
                    self.ensure_anim_timer();
                }
            }
            HitAction::OpenTaskManager => {
                autostart::open_task_manager(self.settings.hwnd);
            }
            HitAction::ResetHistoryToday => {
                self.history.reset_today();
            }
            HitAction::ClearHistoryAll => {
                self.history.clear_all();
            }
            HitAction::ToggleAutostart => {
                let target = !self.cfg.launch_at_startup;
                if autostart::set_autostart(target) {
                    self.cfg.launch_at_startup = target;
                    self.cfg.save();
                }
                self.ensure_anim_timer();
            }
            HitAction::OpenConfigFolder => {
                autostart::open_config_folder(self.settings.hwnd);
            }
            HitAction::ExitApp => {
                self.exiting = true;
                self.cfg.save();
                self.history.save_if_needed(true);
                self.tray.hide();
                unsafe {
                    PostQuitMessage(0);
                }
                return;
            }
        }
        self.render_all();
        self.update_tray_tooltip();
    }
}

fn with_app<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    APP.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            guard.as_mut().map(f)
        } else {
            None
        }
    })
}

fn lo_i16(l: isize) -> f32 {
    (l as i16) as f32
}

fn hi_i16(l: isize) -> f32 {
    ((l >> 16) as i16) as f32
}

fn request_mouse_leave(hwnd: HWND) {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe {
        let _ = TrackMouseEvent(&mut tme);
    }
}

fn snap_to_work_area(hwnd: HWND) {
    unsafe {
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return;
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return;
        }
        let wa = mi.rcWork;
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let snap = 18;
        let mut nx = rc.left;
        let mut ny = rc.top;
        if (nx - wa.left).abs() < snap { nx = wa.left + 8; }
        if (wa.right - (nx + w)).abs() < snap { nx = wa.right - w - 8; }
        if (ny - wa.top).abs() < snap { ny = wa.top + 8; }
        if (wa.bottom - (ny + h)).abs() < snap { ny = wa.bottom - h - 8; }
        nx = nx.clamp(wa.left, (wa.right - w).max(wa.left));
        ny = ny.clamp(wa.top, (wa.bottom - h).max(wa.top));
        if nx != rc.left || ny != rc.top {
            let _ = SetWindowPos(hwnd, HWND::default(), nx, ny, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

unsafe extern "system" fn widget_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(res) = with_app(|app| {
        if app.wm_taskbar_created != 0 && msg == app.wm_taskbar_created {
            if app.cfg.show_tray_icon {
                let s = &app.monitor.snapshot;
                app.tray.show(&format!("Fluent Traffic Monitor\n↑ {}  ↓ {}", app.cfg.format_speed(s.up_bps), app.cfg.format_speed(s.down_bps)));
            }
            if app.cfg.taskbar_enabled {
                let dpi = AppState::dpi_scale_of(app.widget.hwnd);
                app.taskbar.attach_to_taskbar();
                app.taskbar.set_visible(true, &app.cfg, dpi);
            }
            return Some(LRESULT(0));
        }

        match msg {
            WM_NCCALCSIZE => Some(LRESULT(0)),
            WM_NCHITTEST => Some(LRESULT(HTCLIENT as isize)),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let pal = app.current_palette();
                let dpi = AppState::dpi_scale_of(hwnd);
                app.widget.render(&app.gfx, &app.cfg, &app.monitor.snapshot, &pal, dpi);
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            WM_TIMER => {
                if wparam.0 == TIMER_MONITOR {
                    let poll_gpu = app.needs_gpu_poll();
                    let (du, dd) = app.monitor.sample(&app.cfg.selected_adapter, poll_gpu);
                    app.history.add_delta(du, dd);
                    app.history.save_if_needed(false);
                    app.render_all();
                    app.update_tray_tooltip();
                } else if wparam.0 == TIMER_ANIM {
                    let now = Instant::now();
                    let dt = now.duration_since(app.last_anim_tick).as_secs_f32().clamp(0.001, 0.05);
                    app.last_anim_tick = now;

                    let mut still_anim = false;
                    // Theme transition
                    if app.theme_t < 1.0 {
                        app.theme_t = (app.theme_t + dt * 5.0).min(1.0);
                        still_anim |= app.theme_t < 1.0;
                    }
                    // Widget hover button fade
                    let target_ha = if app.widget.hover != WidgetHover::None { 1.0 } else { 0.0 };
                    let dha = target_ha - app.widget.hover_alpha;
                    if dha.abs() > 0.01 {
                        app.widget.hover_alpha += dha * (dt * 12.0).min(1.0);
                        still_anim = true;
                    } else {
                        app.widget.hover_alpha = target_ha;
                    }
                    // Settings drill-down & switches
                    if app.settings.visible {
                        let dpi_s = AppState::dpi_scale_of(app.settings.hwnd);
                        still_anim |= app.settings.tick_animation(
                            dt,
                            &app.cfg,
                            app.monitor.snapshot.adapters.len(),
                            dpi_s,
                        );
                    }
                    app.render_widget_and_settings();
                    if !still_anim {
                        app.stop_anim_timer();
                    }
                }
                Some(LRESULT(0))
            }
            WM_SETTINGCHANGE => {
                if app.cfg.theme_mode == crate::config::ThemeMode::System {
                    app.update_theme_target(false);
                    app.render_all();
                }
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                let dpi_y = ((wparam.0 >> 16) & 0xFFFF) as f32;
                let dpi = if dpi_y > 0.0 { dpi_y / 96.0 } else { AppState::dpi_scale_of(hwnd) };
                if lparam.0 != 0 {
                    let sug = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        sug.left,
                        sug.top,
                        sug.right - sug.left,
                        sug.bottom - sug.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                app.widget.invalidate_rt();
                app.widget.sync_window_props(&app.cfg, app.is_dark, dpi);
                app.render_all();
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                request_mouse_leave(hwnd);
                let dpi = AppState::dpi_scale_of(hwnd);
                let lx = lo_i16(lparam.0) / dpi;
                let ly = hi_i16(lparam.0) / dpi;
                let next_hover = app.widget.hit_test(lx, ly);
                if next_hover != app.widget.hover {
                    app.widget.hover = next_hover;
                    app.ensure_anim_timer();
                }
                if matches!(next_hover, WidgetHover::SettingsBtn | WidgetHover::PinBtn) {
                    if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                        let _ = SetCursor(c);
                    }
                } else if let Ok(c) = LoadCursorW(None, IDC_ARROW) {
                    let _ = SetCursor(c);
                }
                if app.dragging && !app.cfg.lock_position {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let dx = pt.x - app.drag_start_cursor.x;
                    let dy = pt.y - app.drag_start_cursor.y;
                    if dx.abs() > 3 || dy.abs() > 3 {
                        app.drag_moved = true;
                    }
                    if app.drag_moved {
                        let _ = SetWindowPos(
                            hwnd,
                            HWND::default(),
                            app.drag_start_win.x + dx,
                            app.drag_start_win.y + dy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                if app.widget.hover != WidgetHover::None {
                    app.widget.hover = WidgetHover::None;
                    app.ensure_anim_timer();
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                let dpi = AppState::dpi_scale_of(hwnd);
                let lx = lo_i16(lparam.0) / dpi;
                let ly = hi_i16(lparam.0) / dpi;
                match app.widget.hit_test(lx, ly) {
                    WidgetHover::SettingsBtn => {
                        if app.settings.visible {
                            app.settings.close();
                            app.settings_closed_at = Instant::now();
                        } else if app.settings_closed_at.elapsed().as_millis() > 250 {
                            app.open_settings(Some(hwnd), None, SettingsPage::Root);
                        }
                    }
                    WidgetHover::PinBtn => {
                        app.cfg.lock_position = !app.cfg.lock_position;
                        app.cfg.save();
                        app.render_all();
                    }
                    WidgetHover::Body | WidgetHover::None => {
                        if !app.cfg.lock_position {
                            let mut pt = POINT::default();
                            let _ = GetCursorPos(&mut pt);
                            let mut rc = RECT::default();
                            let _ = GetWindowRect(hwnd, &mut rc);
                            app.dragging = true;
                            app.drag_moved = false;
                            app.drag_start_cursor = pt;
                            app.drag_start_win = POINT { x: rc.left, y: rc.top };
                            let _ = SetCapture(hwnd);
                        }
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                if app.dragging {
                    app.dragging = false;
                    let _ = ReleaseCapture();
                    if app.drag_moved {
                        snap_to_work_area(hwnd);
                        let mut rc = RECT::default();
                        if GetWindowRect(hwnd, &mut rc).is_ok() {
                            app.cfg.widget_x = rc.left;
                            app.cfg.widget_y = rc.top;
                            app.cfg.widget_pos_saved = true;
                            app.cfg.save();
                        }
                    }
                }
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED => {
                if app.dragging {
                    app.dragging = false;
                    app.drag_moved = false;
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDBLCLK => {
                let dpi = AppState::dpi_scale_of(hwnd);
                let lx = lo_i16(lparam.0) / dpi;
                let ly = hi_i16(lparam.0) / dpi;
                if matches!(app.widget.hit_test(lx, ly), WidgetHover::Body | WidgetHover::None) {
                    app.open_settings(Some(hwnd), None, SettingsPage::SystemInfo);
                }
                Some(LRESULT(0))
            }
            WM_RBUTTONUP => {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                app.open_settings(Some(hwnd), Some(pt), SettingsPage::Root);
                Some(LRESULT(0))
            }
            WM_OPEN_SETTINGS => {
                app.open_settings(Some(hwnd), None, SettingsPage::Root);
                Some(LRESULT(0))
            }
            WM_TRAY_ICON => {
                let ev = (lparam.0 & 0xFFFF) as u32;
                if ev == WM_LBUTTONUP || ev == WM_RBUTTONUP {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    if app.settings.visible {
                        app.settings.close();
                    } else {
                        app.open_settings(None, Some(pt), SettingsPage::Root);
                    }
                } else if ev == WM_LBUTTONDBLCLK {
                    app.open_settings(None, None, SettingsPage::SystemInfo);
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                app.exiting = true;
                app.cfg.save();
                app.history.save_if_needed(true);
                app.tray.hide();
                PostQuitMessage(0);
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                Some(LRESULT(0))
            }
            _ => None,
        }
    }) {
        if let Some(r) = res {
            return r;
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(res) = with_app(|app| {
        match msg {
            WM_NCCALCSIZE => Some(LRESULT(0)),
            WM_NCHITTEST => Some(LRESULT(HTCLIENT as isize)),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let pal = app.current_palette();
                let dpi = AppState::dpi_scale_of(hwnd);
                app.settings.render(
                    &app.gfx,
                    &app.cfg,
                    &app.monitor.snapshot,
                    &app.history,
                    &pal,
                    dpi,
                );
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                request_mouse_leave(hwnd);
                let dpi = AppState::dpi_scale_of(hwnd);
                let lx = lo_i16(lparam.0) / dpi;
                let ly = hi_i16(lparam.0) / dpi;
                if app.settings.on_mouse_move(lx, ly) {
                    let pal = app.current_palette();
                    app.settings.render(
                        &app.gfx,
                        &app.cfg,
                        &app.monitor.snapshot,
                        &app.history,
                        &pal,
                        dpi,
                    );
                }
                if app.settings.has_hover() {
                    if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                        let _ = SetCursor(c);
                    }
                } else if let Ok(c) = LoadCursorW(None, IDC_ARROW) {
                    let _ = SetCursor(c);
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                if app.settings.on_mouse_leave() {
                    let pal = app.current_palette();
                    let dpi = AppState::dpi_scale_of(hwnd);
                    app.settings.render(
                        &app.gfx,
                        &app.cfg,
                        &app.monitor.snapshot,
                        &app.history,
                        &pal,
                        dpi,
                    );
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let dpi = AppState::dpi_scale_of(hwnd);
                let lx = lo_i16(lparam.0) / dpi;
                let ly = hi_i16(lparam.0) / dpi;
                let action = app.settings.on_click(lx, ly);
                app.handle_settings_action(action);
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                if wparam.0 == VK_ESCAPE.0 as usize {
                    if app.settings.page == SettingsPage::Root {
                        app.settings.close();
                    } else {
                        app.settings.navigate(SettingsPage::Root, app.monitor.snapshot.adapters.len());
                        app.ensure_anim_timer();
                    }
                    return Some(LRESULT(0));
                } else if wparam.0 == VK_BACK.0 as usize && app.settings.page != SettingsPage::Root {
                    app.settings.navigate(SettingsPage::Root, app.monitor.snapshot.adapters.len());
                    app.ensure_anim_timer();
                    return Some(LRESULT(0));
                }
                None
            }
            WM_DPICHANGED => {
                let dpi_y = ((wparam.0 >> 16) & 0xFFFF) as f32;
                let dpi = if dpi_y > 0.0 { dpi_y / 96.0 } else { AppState::dpi_scale_of(hwnd) };
                if lparam.0 != 0 {
                    let sug = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        sug.left,
                        sug.top,
                        sug.right - sug.left,
                        sug.bottom - sug.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                app.settings.invalidate_rt();
                let pal = app.current_palette();
                app.settings.render(
                    &app.gfx,
                    &app.cfg,
                    &app.monitor.snapshot,
                    &app.history,
                    &pal,
                    dpi,
                );
                Some(LRESULT(0))
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) == WA_INACTIVE as usize {
                    // Close automatically on click outside (like a native Fluent flyout),
                    // skipping any spurious deactivate right after opening.
                    if app.settings.visible && app.settings_just_opened_at.elapsed().as_millis() > 180 {
                        app.settings.close();
                        app.settings_closed_at = Instant::now();
                    }
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                app.settings.close();
                Some(LRESULT(0))
            }
            _ => None,
        }
    }) {
        if let Some(r) = res {
            return r;
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn taskbar_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(res) = with_app(|app| {
        match msg {
            WM_MOUSEMOVE => {
                request_mouse_leave(hwnd);
                if !app.taskbar_hovered {
                    app.taskbar_hovered = true;
                    let dpi = AppState::dpi_scale_of(app.widget.hwnd);
                    app.taskbar.render(&app.gfx, &app.cfg, &app.monitor.snapshot, dpi, true);
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                if app.taskbar_hovered {
                    app.taskbar_hovered = false;
                    let dpi = AppState::dpi_scale_of(app.widget.hwnd);
                    app.taskbar.render(&app.gfx, &app.cfg, &app.monitor.snapshot, dpi, false);
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                if app.settings.visible {
                    app.settings.close();
                } else {
                    app.open_settings(None, Some(pt), SettingsPage::Root);
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDBLCLK => {
                autostart::open_task_manager(hwnd);
                Some(LRESULT(0))
            }
            _ => None,
        }
    }) {
        if let Some(r) = res {
            return r;
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        // Single-instance check
        let mutex_name = wide_null("Local\\FluentTrafficMonitor_SingleInstance_v1");
        let _mutex = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr()));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let cls = wide_null(WIDGET_CLASS);
            if let Ok(existing) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
                if !existing.0.is_null() {
                    let _ = PostMessageW(existing, WM_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
                }
            }
            CoUninitialize();
            return;
        }

        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let arrow_cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();

        let w_cls = wide_null(WIDGET_CLASS);
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(widget_wndproc),
            hInstance: hinst.into(),
            hCursor: arrow_cursor,
            lpszClassName: PCWSTR(w_cls.as_ptr()),
            ..Default::default()
        });

        let s_cls = wide_null(SETTINGS_CLASS);
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(settings_wndproc),
            hInstance: hinst.into(),
            hCursor: arrow_cursor,
            lpszClassName: PCWSTR(s_cls.as_ptr()),
            ..Default::default()
        });

        let t_cls = wide_null(TASKBAR_CLASS);
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(taskbar_wndproc),
            hInstance: hinst.into(),
            hCursor: arrow_cursor,
            lpszClassName: PCWSTR(t_cls.as_ptr()),
            ..Default::default()
        });

        let title = wide_null("Fluent Traffic Monitor");
        let widget_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(w_cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            100,
            100,
            320,
            48,
            None,
            None,
            hinst,
            None,
        )
        .expect("Failed to create widget window");

        let settings_title = wide_null("Fluent Traffic Monitor Settings");
        let settings_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(s_cls.as_ptr()),
            PCWSTR(settings_title.as_ptr()),
            WS_POPUP,
            200,
            200,
            344,
            420,
            None,
            None,
            hinst,
            None,
        )
        .expect("Failed to create settings window");

        let taskbar_title = wide_null("Fluent Traffic Monitor Taskbar");
        let taskbar_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(t_cls.as_ptr()),
            PCWSTR(taskbar_title.as_ptr()),
            WS_POPUP,
            0,
            0,
            96,
            40,
            None,
            None,
            hinst,
            None,
        )
        .expect("Failed to create taskbar window");

        let mut cfg = AppConfig::load();
        // Apply CLI overrides before creating tray icon / syncing windows
        let open_settings_flag = std::env::args().any(|a| a == "--open-settings");
        let open_page = std::env::args()
            .skip_while(|a| a != "--page")
            .nth(1)
            .map(|p| match p.as_str() {
                "appearance" => SettingsPage::Appearance,
                "adapters" => SettingsPage::Adapters,
                "display" => SettingsPage::DisplayItems,
                "units" => SettingsPage::Units,
                "taskbar" => SettingsPage::TaskbarTray,
                "history" => SettingsPage::History,
                "info" => SettingsPage::SystemInfo,
                "about" => SettingsPage::StartupAbout,
                _ => SettingsPage::Root,
            })
            .unwrap_or(SettingsPage::Root);
        if let Some(t) = std::env::args().skip_while(|a| a != "--theme").nth(1) {
            match t.as_str() {
                "dark" => cfg.theme_mode = crate::config::ThemeMode::Dark,
                "light" => cfg.theme_mode = crate::config::ThemeMode::Light,
                "system" => cfg.theme_mode = crate::config::ThemeMode::System,
                _ => {}
            }
        }
        // Sync autostart toggle state with actual registry
        cfg.launch_at_startup = autostart::is_autostart_enabled();
        let history = HistoryStore::load();
        let mut monitor = SystemMonitor::new();
        let _ = monitor.sample(&cfg.selected_adapter, true);

        let gfx = GfxContext::new().expect("Failed to initialize Direct2D/DirectWrite");
        let is_dark = resolve_is_dark(cfg.theme_mode);
        let pal = ThemePalette::build(is_dark, cfg.accent_index);

        let mut widget = WidgetView::new(widget_hwnd);
        let settings = SettingsPopup::new(settings_hwnd);
        let mut taskbar = TaskbarOverlay::new(taskbar_hwnd);
        let mut tray = TrayIcon::new(widget_hwnd, is_dark);

        let dpi = AppState::dpi_scale_of(widget_hwnd);
        widget.sync_window_props(&cfg, is_dark, dpi);
        if cfg.widget_pos_saved {
            let pw = (widget.logical_w * dpi).round() as i32;
            let ph = (widget.logical_h * dpi).round() as i32;
            let _ = SetWindowPos(
                widget_hwnd,
                HWND::default(),
                cfg.widget_x,
                cfg.widget_y,
                pw,
                ph,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            snap_to_work_area(widget_hwnd);
        } else {
            widget.place_default(&cfg, dpi);
        }

        if cfg.show_tray_icon {
            tray.show("Fluent Traffic Monitor");
        }
        if cfg.taskbar_enabled {
            taskbar.attach_to_taskbar();
            taskbar.set_visible(true, &cfg, dpi);
        }

        let wm_tb_name = wide_null("TaskbarCreated");
        let wm_taskbar_created = RegisterWindowMessageW(PCWSTR(wm_tb_name.as_ptr()));

        let state = AppState {
            cfg,
            history,
            monitor,
            gfx,
            widget,
            settings,
            taskbar,
            tray,
            wm_taskbar_created,
            is_dark,
            pal_from: pal,
            pal_to: pal,
            theme_t: 1.0,
            dragging: false,
            drag_start_cursor: POINT::default(),
            drag_start_win: POINT::default(),
            drag_moved: false,
            taskbar_hovered: false,
            anim_timer_active: false,
            last_anim_tick: Instant::now(),
            settings_just_opened_at: Instant::now(),
            settings_closed_at: Instant::now() - std::time::Duration::from_secs(10),
            exiting: false,
        };

        APP.with(|cell| {
            *cell.borrow_mut() = Some(state);
        });

        with_app(|app| {
            app.render_all();
            app.restart_monitor_timer();
            if open_settings_flag {
                app.open_settings(Some(widget_hwnd), None, open_page);
            }
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Cleanup
        APP.with(|cell| {
            if let Some(mut s) = cell.borrow_mut().take() {
                s.history.save_if_needed(true);
                s.cfg.save();
                s.tray.hide();
            }
        });

        CoUninitialize();
    }
}
