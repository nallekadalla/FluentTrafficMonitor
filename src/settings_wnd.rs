use crate::config::{
    format_bytes, ACCENT_PRESETS, AppConfig, BackdropMode, LayoutMode, SpeedPrecision, SpeedUnit,
    TaskbarAlign, ThemeMode,
};
use crate::history::HistoryStore;
use crate::monitor::{ADAPTER_ALL, ADAPTER_AUTO, MetricsSnapshot};
use crate::render::{FontRole, GfxContext, Painter, TextAlign};
use crate::theme::{apply_dwm_glass, Rgba, ThemePalette};
use std::collections::HashMap;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::{ID2D1HwndRenderTarget, ID2D1RenderTarget};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE,
    SW_HIDE, SW_SHOW,
};
use windows::Win32::Foundation::POINT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    Root,
    Appearance,
    Adapters,
    DisplayItems,
    Units,
    TaskbarTray,
    History,
    SystemInfo,
    StartupAbout,
}

impl SettingsPage {
    pub fn title(self) -> &'static str {
        match self {
            SettingsPage::Root => "Settings",
            SettingsPage::Appearance => "Appearance",
            SettingsPage::Adapters => "Network Adapter",
            SettingsPage::DisplayItems => "Display Items",
            SettingsPage::Units => "Speed & Units",
            SettingsPage::TaskbarTray => "Taskbar & Tray",
            SettingsPage::History => "Traffic History",
            SettingsPage::SystemInfo => "System Info",
            SettingsPage::StartupAbout => "Startup & About",
        }
    }

    pub fn desired_height(self, adapter_count: usize) -> f32 {
        match self {
            SettingsPage::Root => 54.0 + 8.0 * 44.0 + 14.0,
            SettingsPage::Appearance => 518.0,
            SettingsPage::Adapters => (54.0 + (2 + adapter_count.min(6)) as f32 * 46.0 + 14.0).clamp(220.0, 440.0),
            SettingsPage::DisplayItems => 54.0 + 6.0 * 44.0 + 14.0,
            SettingsPage::Units => 368.0,
            SettingsPage::TaskbarTray => 358.0,
            SettingsPage::History => 384.0,
            SettingsPage::SystemInfo => 456.0,
            SettingsPage::StartupAbout => 296.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitAction {
    None,
    Close,
    Back,
    OpenPage(SettingsPage),
    SetTheme(ThemeMode),
    SetLayout(LayoutMode),
    SetBackdrop(BackdropMode),
    SetAccent(usize),
    SetOpacity(u8),
    ToggleAlwaysOnTop,
    ToggleLockPosition,
    ToggleShowSparkline,
    ToggleClickThrough,
    SelectAdapter(String),
    ToggleShowNet,
    ToggleShowCpu,
    ToggleShowCpuFreq,
    ToggleShowRam,
    ToggleShowGpu,
    ToggleShowDisk,
    SetSpeedUnit(SpeedUnit),
    SetSpeedPrecision(SpeedPrecision),
    SetRefreshMs(u32),
    ToggleCompactLabels,
    ToggleSessionTotal,
    ToggleTaskbar,
    ToggleTaskbarNetOnly,
    SetTaskbarAlign(TaskbarAlign),
    ToggleShowWidget,
    ToggleShowTray,
    OpenTaskManager,
    ResetHistoryToday,
    ClearHistoryAll,
    ToggleAutostart,
    OpenConfigFolder,
    ExitApp,
}

#[derive(Clone)]
struct HitZone {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    id: u32,
    action: HitAction,
}

impl HitZone {
    fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

pub struct SettingsPopup {
    pub hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    pub visible: bool,
    pub logical_w: f32,
    pub logical_h: f32,
    target_h: f32,

    pub page: SettingsPage,
    prev_page: Option<SettingsPage>,
    transition_t: f32,      // 0..1 eased
    transition_dir: f32,    // +1 forward (drill-in), -1 back

    hover_id: Option<u32>,
    hit_zones: Vec<HitZone>,
    switch_anims: HashMap<u32, f32>,
    confirm_clear_all: bool,
    opened_above: bool,
}

impl SettingsPopup {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            rt: None,
            visible: false,
            logical_w: 344.0,
            logical_h: SettingsPage::Root.desired_height(1),
            target_h: SettingsPage::Root.desired_height(1),
            page: SettingsPage::Root,
            prev_page: None,
            transition_t: 1.0,
            transition_dir: 1.0,
            hover_id: None,
            hit_zones: Vec::new(),
            switch_anims: HashMap::new(),
            confirm_clear_all: false,
            opened_above: true,
        }
    }

    pub fn has_hover(&self) -> bool {
        self.hover_id.is_some()
    }

    pub fn invalidate_rt(&mut self) {
        self.rt = None;
    }

    pub fn navigate(&mut self, next: SettingsPage, adapter_count: usize) {
        if next == self.page {
            return;
        }
        self.transition_dir = if next == SettingsPage::Root { -1.0 } else { 1.0 };
        self.prev_page = Some(self.page);
        self.page = next;
        self.transition_t = 0.0;
        self.hover_id = None;
        self.confirm_clear_all = false;
        self.target_h = next.desired_height(adapter_count);
    }

    pub fn open_near(
        &mut self,
        anchor_hwnd: Option<HWND>,
        cursor_pt: Option<POINT>,
        cfg: &AppConfig,
        is_dark: bool,
        adapter_count: usize,
        dpi_scale: f32,
        start_page: SettingsPage,
    ) {
        self.page = start_page;
        self.prev_page = None;
        self.transition_t = 1.0;
        self.hover_id = None;
        self.confirm_clear_all = false;
        self.logical_w = 344.0;
        self.target_h = start_page.desired_height(adapter_count);
        self.logical_h = self.target_h;
        self.visible = true;

        let pw = (self.logical_w * dpi_scale).round() as i32;
        let ph = (self.logical_h * dpi_scale).round() as i32;

        unsafe {
            let pt = if let Some(p) = cursor_pt {
                p
            } else if let Some(ah) = anchor_hwnd {
                let mut rc = RECT::default();
                let _ = GetWindowRect(ah, &mut rc);
                POINT {
                    x: (rc.left + rc.right) / 2,
                    y: rc.top,
                }
            } else {
                POINT { x: 800, y: 500 }
            };

            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            let wa = mi.rcWork;
            let margin = (10.0 * dpi_scale).round() as i32;

            let (mut x, mut y, opened_above) = if let Some(ah) = anchor_hwnd {
                let mut rc = RECT::default();
                let _ = GetWindowRect(ah, &mut rc);
                let x_cand = rc.right - pw;
                let y_above = rc.top - ph - margin;
                if y_above >= wa.top + margin {
                    (x_cand, y_above, true)
                } else {
                    (x_cand, rc.bottom + margin, false)
                }
            } else {
                (pt.x - pw / 2, pt.y - ph - margin, true)
            };
            self.opened_above = opened_above;

            x = x.clamp(wa.left + margin, (wa.right - pw - margin).max(wa.left + margin));
            y = y.clamp(wa.top + margin, (wa.bottom - ph - margin).max(wa.top + margin));

            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, pw, ph, SWP_NOACTIVATE);
            apply_dwm_glass(self.hwnd, is_dark, cfg.backdrop_mode, cfg.opacity_percent);
            self.resize_rt(pw as u32, ph as u32, 96.0 * dpi_scale);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn close(&mut self) {
        self.visible = false;
        self.hover_id = None;
        self.confirm_clear_all = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn resize_rt(&mut self, pw: u32, ph: u32, dpi: f32) {
        if let Some(rt) = &self.rt {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U {
                    width: pw.max(1),
                    height: ph.max(1),
                });
                rt.SetDpi(dpi, dpi);
            }
        }
    }

    pub fn tick_animation(&mut self, dt: f32, cfg: &AppConfig, adapter_count: usize, dpi_scale: f32) -> bool {
        let mut animating = false;
        if self.transition_t < 1.0 {
            self.transition_t = (self.transition_t + dt * 4.8).min(1.0);
            if self.transition_t >= 1.0 {
                self.prev_page = None;
            } else {
                animating = true;
            }
        }

        // Smooth height morphing when drilling into sub-pages
        self.target_h = self.page.desired_height(adapter_count);
        let dh = self.target_h - self.logical_h;
        if dh.abs() > 0.4 {
            let step = dh * (dt * 15.0).min(1.0);
            self.logical_h += step;
            animating = true;
            self.apply_height_anchor_bottom(dpi_scale);
        } else if dh.abs() > 0.01 {
            self.logical_h = self.target_h;
            self.apply_height_anchor_bottom(dpi_scale);
        }

        // Smooth switch knob sliding
        let targets: [(u32, bool); 14] = [
            (201, cfg.always_on_top),
            (202, cfg.lock_position),
            (203, cfg.show_sparkline),
            (204, cfg.click_through),
            (401, cfg.show_net),
            (402, cfg.show_cpu),
            (403, cfg.show_cpu_freq),
            (404, cfg.show_ram),
            (405, cfg.show_gpu),
            (406, cfg.show_disk),
            (504, cfg.compact_labels),
            (505, cfg.show_session_total),
            (601, cfg.taskbar_enabled),
            (602, cfg.taskbar_net_only),
        ];
        for (id, on) in targets {
            let goal = if on { 1.0 } else { 0.0 };
            let cur = self.switch_anims.entry(id).or_insert(goal);
            let diff = goal - *cur;
            if diff.abs() > 0.01 {
                *cur += diff * (dt * 16.0).min(1.0);
                animating = true;
            } else {
                *cur = goal;
            }
        }
        // Extra switches
        for (id, on) in [
            (603, cfg.show_widget),
            (604, cfg.show_tray_icon),
            (901, cfg.launch_at_startup),
        ] {
            let goal = if on { 1.0 } else { 0.0 };
            let cur = self.switch_anims.entry(id).or_insert(goal);
            let diff = goal - *cur;
            if diff.abs() > 0.01 {
                *cur += diff * (dt * 16.0).min(1.0);
                animating = true;
            } else {
                *cur = goal;
            }
        }

        animating
    }

    fn apply_height_anchor_bottom(&mut self, dpi_scale: f32) {
        let pw = (self.logical_w * dpi_scale).round() as i32;
        let ph = (self.logical_h * dpi_scale).round() as i32;
        unsafe {
            let mut rc = RECT::default();
            if GetWindowRect(self.hwnd, &mut rc).is_ok() {
                let hmon = MonitorFromPoint(POINT { x: rc.left, y: rc.bottom }, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let _ = GetMonitorInfoW(hmon, &mut mi);
                let mut new_y = if self.opened_above {
                    rc.bottom - ph
                } else {
                    rc.top
                };
                let max_y = (mi.rcWork.bottom - ph - 8).max(mi.rcWork.top + 8);
                new_y = new_y.clamp(mi.rcWork.top + 8, max_y);
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, rc.left, new_y, pw, ph, SWP_NOACTIVATE);
                self.resize_rt(pw as u32, ph as u32, 96.0 * dpi_scale);
            }
        }
    }

    pub fn on_mouse_move(&mut self, lx: f32, ly: f32) -> bool {
        let next = self
            .hit_zones
            .iter()
            .rev()
            .find(|z| z.contains(lx, ly))
            .map(|z| z.id);
        if next != self.hover_id {
            self.hover_id = next;
            true
        } else {
            false
        }
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        if self.hover_id.is_some() {
            self.hover_id = None;
            true
        } else {
            false
        }
    }

    pub fn on_click(&mut self, lx: f32, ly: f32) -> HitAction {
        let found = self
            .hit_zones
            .iter()
            .rev()
            .find(|z| z.contains(lx, ly))
            .map(|z| z.action.clone())
            .unwrap_or(HitAction::None);

        if matches!(found, HitAction::ClearHistoryAll) && !self.confirm_clear_all {
            self.confirm_clear_all = true;
            return HitAction::None;
        }
        if !matches!(found, HitAction::ClearHistoryAll) {
            self.confirm_clear_all = false;
        }
        found
    }

    fn switch_val(&self, id: u32, fallback: bool) -> f32 {
        self.switch_anims
            .get(&id)
            .copied()
            .unwrap_or(if fallback { 1.0 } else { 0.0 })
    }

    pub fn render(
        &mut self,
        gfx: &GfxContext,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        history: &HistoryStore,
        pal: &ThemePalette,
        dpi_scale: f32,
    ) {
        if !self.visible || self.hwnd.0.is_null() {
            return;
        }
        let pw = (self.logical_w * dpi_scale).round() as u32;
        let ph = (self.logical_h * dpi_scale).round() as u32;
        if self.rt.is_none() {
            self.rt = gfx.create_hwnd_target(self.hwnd, pw, ph, 96.0 * dpi_scale).ok();
        }
        let Some(rt) = self.rt.clone() else {
            return;
        };

        let w = self.logical_w;
        let h = self.logical_h;
        let ease = ease_out_cubic(self.transition_t);
        let slide_dist = 44.0;
        let mut zones = Vec::new();

        unsafe {
            rt.BeginDraw();
            let rt_ref: &ID2D1RenderTarget = &rt;
            let p = Painter::new(rt_ref, gfx);

            p.draw_glass_background(w, h, 8.0, pal, cfg.backdrop_mode, cfg.opacity_percent);

            // Render exiting page briefly during slide transition (no hit zones)
            if let Some(prev) = self.prev_page {
                if ease < 0.99 {
                    let ox = -self.transition_dir * slide_dist * ease;
                    rt.SetTransform(&Matrix3x2::translation(ox, 0.0));
                    let mut dummy = Vec::new();
                    let fade_pal = fade_palette(*pal, 1.0 - ease);
                    self.draw_page(prev, &p, w, cfg, snap, history, &fade_pal, &mut dummy);
                }
            }

            // Render active page with crisp slide-in from right (or left on Back)
            let ix = if self.prev_page.is_some() {
                self.transition_dir * slide_dist * (1.0 - ease)
            } else {
                0.0
            };
            rt.SetTransform(&Matrix3x2::translation(ix, 0.0));
            let active_pal = if self.prev_page.is_some() {
                fade_palette(*pal, 0.25 + 0.75 * ease)
            } else {
                *pal
            };
            self.draw_page(self.page, &p, w, cfg, snap, history, &active_pal, &mut zones);

            rt.SetTransform(&Matrix3x2::identity());

            let hr = rt.EndDraw(None, None);
            if hr.is_err() {
                self.rt = None;
            }
        }

        self.hit_zones = zones;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_page(
        &self,
        page: SettingsPage,
        p: &Painter,
        w: f32,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        history: &HistoryStore,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
    ) {
        // Header bar (identical rhythm to video's Settings / <- Crop header!)
        let hdr_h = 46.0;
        let close_id = 1u32;
        let cx = w - 34.0;
        let cy = 11.0;
        if self.hover_id == Some(close_id) {
            p.fill_rounded(cx, cy, 24.0, 24.0, 12.0, pal.hover_bg);
        }
        p.draw_close_x(
            cx + 12.0,
            cy + 12.0,
            9.0,
            if self.hover_id == Some(close_id) { pal.text_primary } else { pal.text_secondary },
        );
        zones.push(HitZone {
            x: cx,
            y: cy,
            w: 24.0,
            h: 24.0,
            id: close_id,
            action: HitAction::Close,
        });

        if page == SettingsPage::Root {
            p.draw_text("Settings", 18.0, 8.0, w - 70.0, 30.0, FontRole::Title, pal.text_primary, TextAlign::Left);
        } else {
            let back_id = 2u32;
            let bx = 10.0;
            let by = 10.0;
            if self.hover_id == Some(back_id) {
                p.fill_rounded(bx, by, 28.0, 26.0, 8.0, pal.hover_bg);
            }
            p.draw_back_arrow(
                bx + 14.0,
                by + 13.0,
                11.0,
                if self.hover_id == Some(back_id) { pal.text_primary } else { pal.text_secondary },
            );
            zones.push(HitZone {
                x: bx,
                y: by,
                w: 28.0,
                h: 26.0,
                id: back_id,
                action: HitAction::Back,
            });
            p.draw_text(page.title(), 42.0, 8.0, w - 88.0, 30.0, FontRole::Title, pal.text_primary, TextAlign::Left);
        }

        p.line(14.0, hdr_h, w - 14.0, hdr_h, pal.separator, 1.0);

        match page {
            SettingsPage::Root => self.draw_root(p, w, hdr_h + 6.0, cfg, snap, history, pal, zones),
            SettingsPage::Appearance => self.draw_appearance(p, w, hdr_h + 12.0, cfg, pal, zones),
            SettingsPage::Adapters => self.draw_adapters(p, w, hdr_h + 8.0, cfg, snap, pal, zones),
            SettingsPage::DisplayItems => self.draw_display_items(p, w, hdr_h + 8.0, cfg, snap, pal, zones),
            SettingsPage::Units => self.draw_units(p, w, hdr_h + 12.0, cfg, pal, zones),
            SettingsPage::TaskbarTray => self.draw_taskbar_tray(p, w, hdr_h + 10.0, cfg, pal, zones),
            SettingsPage::History => self.draw_history(p, w, hdr_h + 12.0, history, pal, zones),
            SettingsPage::SystemInfo => self.draw_system_info(p, w, hdr_h + 12.0, cfg, snap, pal),
            SettingsPage::StartupAbout => self.draw_startup_about(p, w, hdr_h + 10.0, cfg, snap, pal, zones),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_root(
        &self,
        p: &Painter,
        w: f32,
        mut y: f32,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        history: &HistoryStore,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
    ) {
        let today = history.today();
        let today_sum = format_bytes(today.up_bytes.saturating_add(today.down_bytes));
        let adapter_short = if cfg.selected_adapter == ADAPTER_AUTO {
            "Auto".to_string()
        } else if cfg.selected_adapter == ADAPTER_ALL {
            "All Active".to_string()
        } else {
            snap.active_adapter_name.clone()
        };
        let rows: [(u32, &str, &str, String, SettingsPage); 8] = [
            (10, "\u{E790}", "Appearance", cfg.theme_mode.label().to_string(), SettingsPage::Appearance),
            (11, "\u{E968}", "Network Adapter", adapter_short, SettingsPage::Adapters),
            (12, "\u{E7F4}", "Display Items", format!("{} shown", cfg.visible_item_count()), SettingsPage::DisplayItems),
            (13, "\u{EC4A}", "Speed & Units", format!("{} · {:.1}s", cfg.speed_unit.label(), cfg.refresh_ms as f32 / 1000.0), SettingsPage::Units),
            (14, "\u{E737}", "Taskbar & Tray", if cfg.taskbar_enabled { "On".into() } else { "Off".into() }, SettingsPage::TaskbarTray),
            (15, "\u{E9D2}", "Traffic History", today_sum, SettingsPage::History),
            (16, "\u{E950}", "System Info", format!("{:.0}% CPU", snap.cpu_percent), SettingsPage::SystemInfo),
            (17, "\u{E946}", "Startup & About", format!("{:.1} MB", snap.app_ram_mb), SettingsPage::StartupAbout),
        ];

        for (id, icon, label, value, target) in rows {
            let rh = 44.0;
            let hovered = self.hover_id == Some(id);
            if hovered {
                p.fill_rounded(8.0, y + 2.0, w - 16.0, rh - 4.0, 9.0, pal.hover_bg);
            }
            p.draw_text(icon, 16.0, y, 24.0, rh, FontRole::Icon, if hovered { pal.text_primary } else { pal.text_secondary }, TextAlign::Center);
            p.draw_text(label, 48.0, y, 146.0, rh, FontRole::BodyMedium, pal.text_primary, TextAlign::Left);
            p.draw_text(&value, 198.0, y, w - 232.0, rh, FontRole::Caption, pal.text_secondary, TextAlign::Right);
            p.draw_chevron_right(w - 22.0, y + rh * 0.5, 8.0, pal.text_tertiary);
            zones.push(HitZone {
                x: 8.0,
                y: y + 2.0,
                w: w - 16.0,
                h: rh - 4.0,
                id,
                action: HitAction::OpenPage(target),
            });
            y += rh;
        }
    }

    fn draw_appearance(
        &self,
        p: &Painter,
        w: f32,
        mut y: f32,
        cfg: &AppConfig,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
    ) {
        // Theme tile selector row (matches video's Original / Stretch / Fit to Screen!)
        p.draw_text("Theme", 18.0, y, 100.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
        y += 20.0;
        let tw = (w - 36.0 - 16.0) / 3.0;
        let th = 48.0;
        for (i, (mode, icon)) in [
            (ThemeMode::System, "\u{E770}"),
            (ThemeMode::Dark, "\u{E708}"),
            (ThemeMode::Light, "\u{E706}"),
        ]
        .iter()
        .enumerate()
        {
            let tx = 18.0 + i as f32 * (tw + 8.0);
            let id = 210 + i as u32;
            let active = cfg.theme_mode == *mode;
            self.draw_tile(p, tx, y, tw, th, icon, mode.label(), active, self.hover_id == Some(id), pal);
            zones.push(HitZone { x: tx, y, w: tw, h: th, id, action: HitAction::SetTheme(*mode) });
        }
        y += th + 14.0;

        // Layout tile row
        p.draw_text("Widget Layout", 18.0, y, 120.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
        y += 20.0;
        for (i, (mode, icon)) in [
            (LayoutMode::Pill, "\u{E8A9}"),
            (LayoutMode::Card, "\u{E740}"),
            (LayoutMode::Graph, "\u{E9D9}"),
        ]
        .iter()
        .enumerate()
        {
            let tx = 18.0 + i as f32 * (tw + 8.0);
            let id = 220 + i as u32;
            self.draw_tile(p, tx, y, tw, th, icon, mode.label(), cfg.layout_mode == *mode, self.hover_id == Some(id), pal);
            zones.push(HitZone { x: tx, y, w: tw, h: th, id, action: HitAction::SetLayout(*mode) });
        }
        y += th + 14.0;

        // Glass Backdrop row
        p.draw_text("Glass Effect", 18.0, y, 120.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
        y += 20.0;
        let ph = 32.0;
        for (i, mode) in [BackdropMode::Acrylic, BackdropMode::Mica, BackdropMode::Solid]
            .iter()
            .enumerate()
        {
            let tx = 18.0 + i as f32 * (tw + 8.0);
            let id = 230 + i as u32;
            self.draw_pill_btn(p, tx, y, tw, ph, mode.label(), cfg.backdrop_mode == *mode, self.hover_id == Some(id), pal);
            zones.push(HitZone { x: tx, y, w: tw, h: ph, id, action: HitAction::SetBackdrop(*mode) });
        }
        y += ph + 14.0;

        // Accent color swatches + Opacity pills
        p.draw_text("Accent", 18.0, y, 100.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
        p.draw_text("Opacity", w - 186.0, y, 168.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
        y += 22.0;
        for (i, preset) in ACCENT_PRESETS.iter().enumerate() {
            let cx = 25.0 + i as f32 * 22.0;
            let cy = y + 11.0;
            let id = 240 + i as u32;
            let col = Rgba::from_hex(if pal.is_dark { preset.dark_rgb } else { preset.light_rgb }, 1.0);
            if cfg.accent_index == i {
                p.stroke_circle(cx, cy, 10.0, pal.text_primary, 1.5);
            } else if self.hover_id == Some(id) {
                p.stroke_circle(cx, cy, 9.5, pal.border_outer, 1.2);
            }
            p.fill_circle(cx, cy, 7.0, col);
            zones.push(HitZone { x: cx - 10.5, y: cy - 10.5, w: 21.0, h: 21.0, id, action: HitAction::SetAccent(i) });
        }

        let ox0 = w - 186.0;
        let ow = 39.0;
        for (i, op) in [60u8, 75, 88, 100].iter().enumerate() {
            let ox = ox0 + i as f32 * (ow + 4.0);
            let id = 250 + i as u32;
            let active = (cfg.opacity_percent as i32 - *op as i32).abs() <= 5;
            self.draw_pill_btn(p, ox, y - 2.0, ow, 26.0, &format!("{}%", op), active, self.hover_id == Some(id), pal);
            zones.push(HitZone { x: ox, y: y - 2.0, w: ow, h: 26.0, id, action: HitAction::SetOpacity(*op) });
        }
        y += 38.0;

        p.line(16.0, y, w - 16.0, y, pal.separator, 1.0);
        y += 6.0;

        for (id, label, hint, on, action) in [
            (201u32, "Always on Top", "", cfg.always_on_top, HitAction::ToggleAlwaysOnTop),
            (202, "Lock Widget Position", "", cfg.lock_position, HitAction::ToggleLockPosition),
            (203, "Show Sparkline Graph", "", cfg.show_sparkline, HitAction::ToggleShowSparkline),
            (204, "Click-Through", "Via tray", cfg.click_through, HitAction::ToggleClickThrough),
        ] {
            self.draw_switch_row(p, w, y, id, label, hint, self.switch_val(id, on), pal, zones, action);
            y += 38.0;
        }
    }

    fn draw_adapters(
        &self,
        p: &Painter,
        w: f32,
        mut y: f32,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
    ) {
        let rh = 46.0;
        // Auto row
        let auto_active = cfg.selected_adapter == ADAPTER_AUTO;
        let auto_id = 300u32;
        if self.hover_id == Some(auto_id) || auto_active {
            let bg = if auto_active { pal.accent_soft } else { pal.hover_bg };
            p.fill_rounded(10.0, y + 2.0, w - 20.0, rh - 4.0, 9.0, bg);
        }
        let all_active = cfg.selected_adapter == ADAPTER_ALL;
        p.draw_text("Auto (Most Active)", 20.0, y + 5.0, w - 80.0, 20.0, FontRole::BodyMedium, pal.text_primary, TextAlign::Left);
        let auto_sub = if all_active {
            "Pick busiest active adapter".to_string()
        } else {
            format!("Active: {}", snap.active_adapter_name)
        };
        p.draw_text(&auto_sub, 20.0, y + 23.0, w - 80.0, 16.0, FontRole::Micro, pal.text_secondary, TextAlign::Left);
        if auto_active {
            p.draw_check(w - 28.0, y + rh * 0.5, 11.0, pal.accent);
        }
        zones.push(HitZone { x: 10.0, y: y + 2.0, w: w - 20.0, h: rh - 4.0, id: auto_id, action: HitAction::SelectAdapter(ADAPTER_AUTO.to_string()) });
        y += rh;

        // All Active row (physical NICs only when UP so VPN traffic is not double-counted)
        let all_id = 301u32;
        if self.hover_id == Some(all_id) || all_active {
            let bg = if all_active { pal.accent_soft } else { pal.hover_bg };
            p.fill_rounded(10.0, y + 2.0, w - 20.0, rh - 4.0, 9.0, bg);
        }
        p.draw_text("All Active (Combined)", 20.0, y + 5.0, w - 80.0, 20.0, FontRole::BodyMedium, pal.text_primary, TextAlign::Left);
        let all_sub = if all_active {
            snap.active_adapter_desc.clone()
        } else {
            "Physical NICs only (no VPN 2× count)".to_string()
        };
        p.draw_text(&all_sub, 20.0, y + 23.0, w - 60.0, 16.0, FontRole::Micro, pal.text_secondary, TextAlign::Left);
        if all_active {
            p.draw_check(w - 28.0, y + rh * 0.5, 11.0, pal.accent);
        }
        zones.push(HitZone { x: 10.0, y: y + 2.0, w: w - 20.0, h: rh - 4.0, id: all_id, action: HitAction::SelectAdapter(ADAPTER_ALL.to_string()) });
        y += rh;

        for (i, ad) in snap.adapters.iter().take(6).enumerate() {
            let id = 302 + i as u32;
            let active = cfg.selected_adapter == ad.id
                || cfg.selected_adapter == ad.if_index.to_string();
            if self.hover_id == Some(id) || active {
                let bg = if active { pal.accent_soft } else { pal.hover_bg };
                p.fill_rounded(10.0, y + 2.0, w - 20.0, rh - 4.0, 9.0, bg);
            }
            let dot_col = if ad.is_up && ad.has_gateway {
                pal.down_color
            } else if ad.is_up {
                pal.accent
            } else {
                pal.text_tertiary
            };
            p.fill_circle(22.0, y + 16.0, 3.5, dot_col);
            let name_w = if ad.is_up { w - 148.0 } else { w - 72.0 };
            p.draw_text(&ad.name, 32.0, y + 5.0, name_w, 20.0, FontRole::BodyMedium, pal.text_primary, TextAlign::Left);
            let sub = if ad.ip_address.is_empty() {
                ad.description.clone()
            } else if !ad.is_hardware {
                format!("{} · Virtual/VPN", ad.ip_address)
            } else {
                ad.ip_address.clone()
            };
            p.draw_text(&sub, 32.0, y + 23.0, w - 72.0, 16.0, FontRole::Micro, pal.text_secondary, TextAlign::Left);

            if ad.is_up {
                let spd = format!("↓ {}", cfg.format_speed(ad.down_bps));
                p.draw_text(&spd, w - 110.0, y + 5.0, 74.0, 20.0, FontRole::Micro, pal.text_secondary, TextAlign::Right);
            }
            if active {
                p.draw_check(w - 26.0, y + rh * 0.5, 11.0, pal.accent);
            }
            zones.push(HitZone {
                x: 10.0,
                y: y + 2.0,
                w: w - 20.0,
                h: rh - 4.0,
                id,
                action: HitAction::SelectAdapter(ad.id.clone()),
            });
            y += rh;
        }
    }

    fn draw_display_items(
        &self,
        p: &Painter,
        w: f32,
        mut y: f32,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
    ) {
        let items = [
            (401u32, "Upload & Download", format!("↑ {}  ↓ {}", cfg.format_speed(snap.up_bps), cfg.format_speed(snap.down_bps)), cfg.show_net, HitAction::ToggleShowNet),
            (402, "CPU Usage", format!("{:.0}%", snap.cpu_percent), cfg.show_cpu, HitAction::ToggleShowCpu),
            (403, "CPU Frequency", format!("{:.2} GHz", snap.cpu_freq_ghz), cfg.show_cpu_freq, HitAction::ToggleShowCpuFreq),
            (404, "RAM Usage", format!("{:.1} / {:.1} GB", snap.ram_used_gb, snap.ram_total_gb), cfg.show_ram, HitAction::ToggleShowRam),
            (405, "GPU Usage", if snap.gpu_available { format!("{:.0}%", snap.gpu_percent) } else { "N/A".into() }, cfg.show_gpu, HitAction::ToggleShowGpu),
            (406, "Disk Activity", if snap.disk_available { format!("{:.0}%", snap.disk_percent) } else { "N/A".into() }, cfg.show_disk, HitAction::ToggleShowDisk),
        ];
        for (id, label, preview, on, action) in items {
            self.draw_switch_row(p, w, y, id, label, &preview, self.switch_val(id, on), pal, zones, action);
            y += 44.0;
        }
    }

    fn draw_units(
        &self,
        p: &Painter,
        w: f32,
        mut y: f32,
        cfg: &AppConfig,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
    ) {
        p.draw_text("Speed Unit", 18.0, y, 120.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
        y += 20.0;
        let tw2 = (w - 36.0 - 8.0) / 2.0;
        for (i, (u, lbl)) in [(SpeedUnit::Bytes, "Bytes (B/s)"), (SpeedUnit::Bits, "Bits (bps)")]
            .iter()
            .enumerate()
        {
            let tx = 18.0 + i as f32 * (tw2 + 8.0);
            let id = 510 + i as u32;
            self.draw_pill_btn(p, tx, y, tw2, 34.0, lbl, cfg.speed_unit == *u, self.hover_id == Some(id), pal);
            zones.push(HitZone { x: tx, y, w: tw2, h: 34.0, id, action: HitAction::SetSpeedUnit(*u) });
        }
        y += 50.0;

        p.draw_text("Refresh Rate", 18.0, y, 120.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
        y += 20.0;
        let tw3 = (w - 36.0 - 16.0) / 3.0;
        for (i, (ms, lbl)) in [(500u32, "0.5s Fast"), (1000, "1.0s Normal"), (2000, "2.0s Eco")]
            .iter()
            .enumerate()
        {
            let tx = 18.0 + i as f32 * (tw3 + 8.0);
            let id = 520 + i as u32;
            self.draw_pill_btn(p, tx, y, tw3, 34.0, lbl, cfg.refresh_ms == *ms, self.hover_id == Some(id), pal);
            zones.push(HitZone { x: tx, y, w: tw3, h: 34.0, id, action: HitAction::SetRefreshMs(*ms) });
        }
        y += 50.0;

        p.draw_text("Unit Precision", 18.0, y, 120.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
        y += 20.0;
        for (i, (pr, lbl)) in [(SpeedPrecision::Auto, "Auto Scale"), (SpeedPrecision::KB, "Always KB"), (SpeedPrecision::MB, "Always MB")]
            .iter()
            .enumerate()
        {
            let tx = 18.0 + i as f32 * (tw3 + 8.0);
            let id = 530 + i as u32;
            self.draw_pill_btn(p, tx, y, tw3, 34.0, lbl, cfg.speed_precision == *pr, self.hover_id == Some(id), pal);
            zones.push(HitZone { x: tx, y, w: tw3, h: 34.0, id, action: HitAction::SetSpeedPrecision(*pr) });
        }
        y += 50.0;

        p.line(16.0, y, w - 16.0, y, pal.separator, 1.0);
        y += 8.0;
        self.draw_switch_row(p, w, y, 504, "Compact Labels", "", self.switch_val(504, cfg.compact_labels), pal, zones, HitAction::ToggleCompactLabels);
        y += 42.0;
        self.draw_switch_row(p, w, y, 505, "Show Session Total (Card)", "", self.switch_val(505, cfg.show_session_total), pal, zones, HitAction::ToggleSessionTotal);
    }

    fn draw_taskbar_tray(
        &self,
        p: &Painter,
        w: f32,
        mut y: f32,
        cfg: &AppConfig,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
    ) {
        self.draw_switch_row(p, w, y, 601, "Embed in Taskbar", "Win11", self.switch_val(601, cfg.taskbar_enabled), pal, zones, HitAction::ToggleTaskbar);
        y += 42.0;
        self.draw_switch_row(p, w, y, 602, "Net Only in Taskbar", "", self.switch_val(602, cfg.taskbar_net_only), pal, zones, HitAction::ToggleTaskbarNetOnly);
        y += 42.0;

        p.draw_text("Taskbar Position", 18.0, y + 2.0, 140.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
        y += 22.0;
        let tw2 = (w - 36.0 - 8.0) / 2.0;
        for (i, (al, lbl)) in [
            (TaskbarAlign::RightTray, "Next to Tray"),
            (TaskbarAlign::LeftEdge, "Left Edge"),
        ]
        .iter()
        .enumerate()
        {
            let tx = 18.0 + i as f32 * (tw2 + 8.0);
            let id = 610 + i as u32;
            self.draw_pill_btn(p, tx, y, tw2, 32.0, lbl, cfg.taskbar_align == *al, self.hover_id == Some(id), pal);
            zones.push(HitZone { x: tx, y, w: tw2, h: 32.0, id, action: HitAction::SetTaskbarAlign(*al) });
        }
        y += 46.0;

        p.line(16.0, y, w - 16.0, y, pal.separator, 1.0);
        y += 8.0;

        self.draw_switch_row(p, w, y, 603, "Show Floating Widget", "", self.switch_val(603, cfg.show_widget), pal, zones, HitAction::ToggleShowWidget);
        y += 42.0;
        self.draw_switch_row(p, w, y, 604, "Show System Tray Icon", "", self.switch_val(604, cfg.show_tray_icon), pal, zones, HitAction::ToggleShowTray);
        y += 48.0;

        let id = 620u32;
        self.draw_pill_btn(p, 18.0, y, w - 36.0, 34.0, "Open Windows Task Manager", false, self.hover_id == Some(id), pal);
        zones.push(HitZone { x: 18.0, y, w: w - 36.0, h: 34.0, id, action: HitAction::OpenTaskManager });
    }

    fn draw_history(
        &self,
        p: &Painter,
        w: f32,
        mut y: f32,
        history: &HistoryStore,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
    ) {
        let last7 = history.last_n_days(7);
        let max_total = last7
            .iter()
            .map(|(_, d)| d.up_bytes.saturating_add(d.down_bytes))
            .max()
            .unwrap_or(1)
            .max(1024 * 1024);

        // Bar chart card
        let cx = 16.0;
        let ch = 136.0;
        let cw = w - 32.0;
        p.fill_rounded(cx, y, cw, ch, 10.0, pal.surface_elevated);
        p.stroke_rounded(cx + 0.5, y + 0.5, cw - 1.0, ch - 1.0, 10.0, pal.border_subtle, 1.0);
        p.draw_text("Last 7 Days", cx + 12.0, y + 8.0, 120.0, 16.0, FontRole::Micro, pal.text_secondary, TextAlign::Left);
        p.draw_text(&format!("Peak {}", format_bytes(max_total)), cx + cw - 130.0, y + 8.0, 118.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Right);

        let bar_area_y = y + 32.0;
        let bar_area_h = 74.0;
        let slot_w = (cw - 24.0) / 7.0;
        for (i, (label, d)) in last7.iter().enumerate() {
            let bx = cx + 12.0 + i as f32 * slot_w + (slot_w - 18.0) * 0.5;
            let total = d.up_bytes.saturating_add(d.down_bytes);
            let h_tot = ((total as f32 / max_total as f32) * bar_area_h).max(if total > 0 { 4.0 } else { 2.0 });
            let dn_h = if total > 0 { h_tot * (d.down_bytes as f32 / total as f32) } else { 0.0 };
            let up_h = (h_tot - dn_h).max(0.0);

            p.fill_rounded(bx, bar_area_y, 18.0, bar_area_h, 5.0, pal.separator);
            if total > 0 {
                if dn_h > 0.5 {
                    p.fill_rounded(bx, bar_area_y + bar_area_h - dn_h, 18.0, dn_h, 4.0, pal.down_color);
                }
                if up_h > 0.5 {
                    p.fill_rounded(bx, bar_area_y + bar_area_h - dn_h - up_h, 18.0, up_h, 4.0, pal.up_color);
                }
            }
            p.draw_text(label, bx - 10.0, bar_area_y + bar_area_h + 6.0, 38.0, 16.0, FontRole::Micro, pal.text_tertiary, TextAlign::Center);
        }
        y += ch + 14.0;

        // Summary 2x2 grid
        let today = history.today();
        let s7 = history.sum_last_n_days(7);
        let s30 = history.sum_last_n_days(30);
        let all = history.total_all_time();
        let cards = [
            ("Today", today.up_bytes.saturating_add(today.down_bytes), format!("↑{} ↓{}", format_bytes(today.up_bytes), format_bytes(today.down_bytes))),
            ("7 Days", s7.up_bytes.saturating_add(s7.down_bytes), format!("↑{} ↓{}", format_bytes(s7.up_bytes), format_bytes(s7.down_bytes))),
            ("30 Days", s30.up_bytes.saturating_add(s30.down_bytes), format!("↑{} ↓{}", format_bytes(s30.up_bytes), format_bytes(s30.down_bytes))),
            ("All Time", all.up_bytes.saturating_add(all.down_bytes), format!("↑{} ↓{}", format_bytes(all.up_bytes), format_bytes(all.down_bytes))),
        ];
        let kw = (w - 32.0 - 8.0) / 2.0;
        let kh = 54.0;
        for (i, (title, tot, sub)) in cards.iter().enumerate() {
            let col = (i % 2) as f32;
            let row = (i / 2) as f32;
            let kx = 16.0 + col * (kw + 8.0);
            let ky = y + row * (kh + 8.0);
            p.fill_rounded(kx, ky, kw, kh, 9.0, pal.surface_elevated);
            p.draw_text(title, kx + 10.0, ky + 6.0, kw - 20.0, 14.0, FontRole::Micro, pal.text_tertiary, TextAlign::Left);
            p.draw_text(&format_bytes(*tot), kx + 10.0, ky + 19.0, kw - 20.0, 18.0, FontRole::ValueMedium, pal.text_primary, TextAlign::Left);
            p.draw_text(sub, kx + 10.0, ky + 36.0, kw - 20.0, 14.0, FontRole::Micro, pal.text_secondary, TextAlign::Left);
        }
        y += kh * 2.0 + 20.0;

        // Action buttons
        let bw = (w - 32.0 - 8.0) / 2.0;
        self.draw_pill_btn(p, 16.0, y, bw, 32.0, "Reset Today", false, self.hover_id == Some(701), pal);
        zones.push(HitZone { x: 16.0, y, w: bw, h: 32.0, id: 701, action: HitAction::ResetHistoryToday });

        let clear_lbl = if self.confirm_clear_all { "Confirm Clear?" } else { "Clear All" };
        let clear_pal = if self.confirm_clear_all {
            ThemePalette { text_primary: pal.danger, border_subtle: pal.danger, ..*pal }
        } else {
            *pal
        };
        self.draw_pill_btn(p, 16.0 + bw + 8.0, y, bw, 32.0, clear_lbl, false, self.hover_id == Some(702), &clear_pal);
        zones.push(HitZone { x: 16.0 + bw + 8.0, y, w: bw, h: 32.0, id: 702, action: HitAction::ClearHistoryAll });
    }

    fn draw_system_info(
        &self,
        p: &Painter,
        w: f32,
        mut y: f32,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        pal: &ThemePalette,
    ) {
        // Dual network area graph
        let gx = 16.0;
        let gw = w - 32.0;
        let gh = 92.0;
        p.fill_rounded(gx, y, gw, gh, 10.0, pal.surface_elevated);
        p.stroke_rounded(gx + 0.5, y + 0.5, gw - 1.0, gh - 1.0, 10.0, pal.border_subtle, 1.0);

        let dn: Vec<f32> = snap.hist_down.iter().map(|&v| v as f32).collect();
        let up: Vec<f32> = snap.hist_up.iter().map(|&v| v as f32).collect();
        let max_v = dn.iter().chain(up.iter()).copied().fold(2048.0f32, f32::max);
        p.draw_sparkline(gx + 3.0, y + 24.0, gw - 6.0, gh - 28.0, &dn, max_v, pal.down_color, 0.30, 1.5);
        p.draw_sparkline(gx + 3.0, y + 24.0, gw - 6.0, gh - 28.0, &up, max_v, pal.up_color, 0.16, 1.3);

        p.draw_text(&format!("↑ {}", cfg.format_speed(snap.up_bps)), gx + 10.0, y + 6.0, 94.0, 18.0, FontRole::CaptionBold, pal.up_color, TextAlign::Left);
        p.draw_text(&format!("↓ {}", cfg.format_speed(snap.down_bps)), gx + 106.0, y + 6.0, 94.0, 18.0, FontRole::CaptionBold, pal.down_color, TextAlign::Left);
        p.draw_text(&format!("peak {}", cfg.format_speed(max_v as f64)), gx + gw - 108.0, y + 6.0, 98.0, 18.0, FontRole::Micro, pal.text_tertiary, TextAlign::Right);
        y += gh + 12.0;

        // Hardware bars
        let hw = [
            ("CPU", snap.cpu_percent, format!("{:.0}% · {:.2} GHz", snap.cpu_percent, snap.cpu_freq_ghz), pal.cpu_color),
            ("RAM", snap.ram_percent, format!("{:.1} / {:.1} GB ({:.0}%)", snap.ram_used_gb, snap.ram_total_gb, snap.ram_percent), pal.ram_color),
            ("GPU", snap.gpu_percent, if snap.gpu_available { format!("{:.0}%", snap.gpu_percent) } else { "Unavailable".into() }, pal.gpu_color),
            ("Disk", snap.disk_percent, if snap.disk_available { format!("{:.0}%", snap.disk_percent) } else { "Unavailable".into() }, pal.disk_color),
        ];
        for (lbl, pct, val, col) in hw {
            p.draw_text(lbl, 18.0, y, 50.0, 16.0, FontRole::CaptionBold, col, TextAlign::Left);
            p.draw_text(&val, 70.0, y, w - 88.0, 16.0, FontRole::Caption, pal.text_primary, TextAlign::Right);
            p.draw_progress_bar(18.0, y + 20.0, w - 36.0, 5.0, pct / 100.0, pal.surface_elevated, col);
            y += 34.0;
        }
        y += 4.0;
        p.line(16.0, y, w - 16.0, y, pal.separator, 1.0);
        y += 8.0;

        let link = if snap.active_link_mbps > 0 { format!("{} Mbps", snap.active_link_mbps) } else { "-".into() };
        let kv = [
            ("Adapter", snap.active_adapter_name.clone()),
            ("IPv4", snap.active_ip.clone()),
            ("Gateway", snap.active_gateway.clone()),
            ("MAC", snap.active_mac.clone()),
            ("Link Speed", link),
            ("Session Total", format!("↑ {}  ↓ {}", format_bytes(snap.session_up_bytes), format_bytes(snap.session_down_bytes))),
        ];
        for (k, v) in kv {
            p.draw_text(k, 18.0, y, 92.0, 20.0, FontRole::Caption, pal.text_tertiary, TextAlign::Left);
            p.draw_text(&v, 110.0, y, w - 128.0, 20.0, FontRole::CaptionBold, pal.text_primary, TextAlign::Right);
            y += 22.0;
        }
    }

    fn draw_startup_about(
        &self,
        p: &Painter,
        w: f32,
        mut y: f32,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
    ) {
        // Brand card
        p.fill_rounded(16.0, y, w - 32.0, 74.0, 10.0, pal.surface_elevated);
        p.stroke_rounded(16.5, y + 0.5, w - 33.0, 73.0, 10.0, pal.border_subtle, 1.0);
        p.fill_rounded(28.0, y + 17.0, 40.0, 40.0, 10.0, pal.accent_soft);
        p.draw_up_arrow(43.0, y + 37.0, 11.0, pal.accent);
        p.draw_down_arrow(53.0, y + 37.0, 11.0, pal.down_color);
        p.draw_text("Fluent Traffic Monitor", 80.0, y + 12.0, w - 110.0, 20.0, FontRole::BodyMedium, pal.text_primary, TextAlign::Left);
        p.draw_text("v1.0.0 · Pure Rust + Direct2D + DWM Acrylic", 80.0, y + 33.0, w - 110.0, 16.0, FontRole::Micro, pal.text_secondary, TextAlign::Left);
        p.draw_text(&format!("Live footprint: {:.1} MB RAM", snap.app_ram_mb), 80.0, y + 50.0, w - 110.0, 16.0, FontRole::Micro, pal.accent, TextAlign::Left);
        y += 88.0;

        self.draw_switch_row(p, w, y, 901, "Launch at Windows Startup", "", self.switch_val(901, cfg.launch_at_startup), pal, zones, HitAction::ToggleAutostart);
        y += 48.0;

        let id_cfg = 910u32;
        self.draw_pill_btn(p, 16.0, y, w - 32.0, 34.0, "Open Config & History Folder", false, self.hover_id == Some(id_cfg), pal);
        zones.push(HitZone { x: 16.0, y, w: w - 32.0, h: 34.0, id: id_cfg, action: HitAction::OpenConfigFolder });
        y += 44.0;

        let id_exit = 911u32;
        let exit_pal = ThemePalette { text_primary: pal.danger, border_subtle: pal.danger.with_alpha(0.35), ..*pal };
        self.draw_pill_btn(p, 16.0, y, w - 32.0, 34.0, "Exit Application", false, self.hover_id == Some(id_exit), &exit_pal);
        zones.push(HitZone { x: 16.0, y, w: w - 32.0, h: 34.0, id: id_exit, action: HitAction::ExitApp });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_tile(
        &self,
        p: &Painter,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        icon: &str,
        label: &str,
        active: bool,
        hovered: bool,
        pal: &ThemePalette,
    ) {
        let bg = if active {
            pal.active_bg
        } else if hovered {
            pal.hover_bg
        } else {
            pal.surface_elevated
        };
        let border = if active {
            pal.active_border
        } else {
            pal.border_subtle
        };
        p.fill_rounded(x, y, w, h, 9.0, bg);
        p.stroke_rounded(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 9.0, border, if active { 1.2 } else { 1.0 });
        let col = if active { pal.text_primary } else { pal.text_secondary };
        p.draw_text(icon, x, y + 6.0, w, 20.0, FontRole::IconSmall, if active { pal.accent } else { col }, TextAlign::Center);
        p.draw_text(label, x + 2.0, y + 26.0, w - 4.0, 16.0, FontRole::Micro, col, TextAlign::Center);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_pill_btn(
        &self,
        p: &Painter,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        active: bool,
        hovered: bool,
        pal: &ThemePalette,
    ) {
        let bg = if active {
            pal.active_bg
        } else if hovered {
            pal.hover_bg
        } else {
            pal.surface_elevated
        };
        let border = if active {
            pal.active_border
        } else {
            pal.border_subtle
        };
        p.fill_rounded(x, y, w, h, 8.0, bg);
        p.stroke_rounded(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 8.0, border, if active { 1.2 } else { 1.0 });
        let role = if w < 44.0 { FontRole::Micro } else { FontRole::CaptionBold };
        let pad = if w < 44.0 { 2.0 } else { 4.0 };
        p.draw_text(
            label,
            x + pad,
            y,
            w - pad * 2.0,
            h,
            role,
            if active || hovered { pal.text_primary } else { pal.text_secondary },
            TextAlign::Center,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_switch_row(
        &self,
        p: &Painter,
        w: f32,
        y: f32,
        id: u32,
        label: &str,
        right_hint: &str,
        on_t: f32,
        pal: &ThemePalette,
        zones: &mut Vec<HitZone>,
        action: HitAction,
    ) {
        let rh = 38.0;
        if self.hover_id == Some(id) {
            p.fill_rounded(10.0, y + 1.0, w - 20.0, rh - 2.0, 8.0, pal.hover_bg);
        }
        if !right_hint.is_empty() {
            p.draw_text(label, 18.0, y, w - 208.0, rh, FontRole::Body, pal.text_primary, TextAlign::Left);
            p.draw_text(right_hint, w - 196.0, y, 134.0, rh, FontRole::Micro, pal.text_tertiary, TextAlign::Right);
        } else {
            p.draw_text(label, 18.0, y, w - 82.0, rh, FontRole::Body, pal.text_primary, TextAlign::Left);
        }
        p.draw_switch(w - 54.0, y + (rh - 19.0) * 0.5, on_t, pal);
        zones.push(HitZone {
            x: 10.0,
            y: y + 1.0,
            w: w - 20.0,
            h: rh - 2.0,
            id,
            action,
        });
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

fn fade_palette(mut p: ThemePalette, alpha: f32) -> ThemePalette {
    let a = alpha.clamp(0.0, 1.0);
    p.text_primary.a *= a;
    p.text_secondary.a *= a;
    p.text_tertiary.a *= a;
    p.surface_elevated.a *= a;
    p.border_subtle.a *= a;
    p.hover_bg.a *= a;
    p.active_bg.a *= a;
    p.active_border.a *= a;
    p.accent.a *= a;
    p.accent_soft.a *= a;
    p.separator.a *= a;
    p.up_color.a *= a;
    p.down_color.a *= a;
    p.cpu_color.a *= a;
    p.ram_color.a *= a;
    p.gpu_color.a *= a;
    p.disk_color.a *= a;
    p.danger.a *= a;
    p.switch_off_bg.a *= a;
    p.switch_knob.a *= a;
    p
}
