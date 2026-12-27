use crate::config::{AppConfig, LayoutMode};
use crate::monitor::MetricsSnapshot;
use crate::render::{FontRole, GfxContext, Painter, TextAlign};
use crate::theme::{apply_dwm_glass, ThemePalette};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::{ID2D1HwndRenderTarget, ID2D1RenderTarget};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, SetWindowLongW, SetWindowPos, ShowWindow, SystemParametersInfoW,
    GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST, SET_WINDOW_POS_FLAGS, SPI_GETWORKAREA,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_SHOWWINDOW, SW_HIDE,
    WS_EX_TRANSPARENT,
};
use windows::Win32::Foundation::RECT;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WidgetHover {
    None,
    SettingsBtn,
    PinBtn,
    Body,
}

#[derive(Clone, Copy)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectF {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

pub struct WidgetView {
    pub hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    pub logical_w: f32,
    pub logical_h: f32,
    pub hover: WidgetHover,
    pub hover_alpha: f32, // smooth fade for action buttons on hover!
    settings_btn: RectF,
    pin_btn: RectF,
}

impl WidgetView {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            rt: None,
            logical_w: 320.0,
            logical_h: 50.0,
            hover: WidgetHover::None,
            hover_alpha: 0.0,
            settings_btn: RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
            pin_btn: RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
        }
    }

    pub fn desired_logical_size(cfg: &AppConfig) -> (f32, f32) {
        match cfg.layout_mode {
            LayoutMode::Pill => {
                let mut w = 12.0; // left padding
                if cfg.show_net {
                    w += 112.0;
                    if cfg.show_sparkline {
                        w += 58.0;
                    }
                }
                let mut extras = 0;
                if cfg.show_cpu { extras += 1; }
                if cfg.show_cpu_freq { extras += 1; }
                if cfg.show_ram { extras += 1; }
                if cfg.show_gpu { extras += 1; }
                if cfg.show_disk { extras += 1; }
                if extras > 0 {
                    if cfg.show_net { w += 12.0; }
                    w += extras as f32 * 58.0;
                }
                if !cfg.show_net && extras == 0 {
                    w += 120.0;
                }
                // Space for settings gear icon pill + right padding
                w += 42.0;
                (w.clamp(196.0, 640.0), 48.0)
            }
            LayoutMode::Card => {
                let mut rows = 0;
                if cfg.show_net { rows += 2; }
                if cfg.show_cpu { rows += 1; }
                if cfg.show_cpu_freq { rows += 1; }
                if cfg.show_ram { rows += 1; }
                if cfg.show_gpu { rows += 1; }
                if cfg.show_disk { rows += 1; }
                let rows = rows.max(1);
                let spark_h = if cfg.show_sparkline && cfg.show_net { 34.0 } else { 0.0 };
                let total_row_h = rows as f32 * 26.0;
                let footer_h = if cfg.show_session_total { 22.0 } else { 0.0 };
                (228.0, 38.0 + total_row_h + spark_h + footer_h + 10.0)
            }
            LayoutMode::Graph => {
                let chip_count = [
                    cfg.show_cpu,
                    cfg.show_cpu_freq,
                    cfg.show_ram,
                    cfg.show_gpu,
                    cfg.show_disk,
                ]
                .iter()
                .filter(|&&v| v)
                .count();
                let w = if chip_count >= 5 { 370.0 } else { 304.0 };
                (w, 134.0)
            }
        }
    }

    pub fn sync_window_props(&mut self, cfg: &AppConfig, is_dark: bool, dpi_scale: f32) {
        let (lw, lh) = Self::desired_logical_size(cfg);
        self.logical_w = lw;
        self.logical_h = lh;
        let pw = (lw * dpi_scale).round() as i32;
        let ph = (lh * dpi_scale).round() as i32;

        unsafe {
            // Apply click-through extended style
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE);
            let desired_ex = if cfg.click_through {
                ex | WS_EX_TRANSPARENT.0 as i32
            } else {
                ex & !(WS_EX_TRANSPARENT.0 as i32)
            };
            if desired_ex != ex {
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, desired_ex);
            }

            let z_order = if cfg.always_on_top {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };

            let _ = SetWindowPos(
                self.hwnd,
                z_order,
                0,
                0,
                pw,
                ph,
                SWP_NOMOVE | SWP_NOACTIVATE | SWP_FRAMECHANGED | if cfg.show_widget { SWP_SHOWWINDOW } else { SET_WINDOW_POS_FLAGS(0) },
            );

            if !cfg.show_widget {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }

        apply_dwm_glass(self.hwnd, is_dark, cfg.backdrop_mode, cfg.opacity_percent);
        self.resize_rt(pw as u32, ph as u32, 96.0 * dpi_scale);
    }

    pub fn place_default(&self, cfg: &AppConfig, dpi_scale: f32) {
        let pw = (self.logical_w * dpi_scale).round() as i32;
        let ph = (self.logical_h * dpi_scale).round() as i32;
        unsafe {
            let mut work = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut _ as *mut _),
                Default::default(),
            );
            let x = work.right - pw - (24.0 * dpi_scale) as i32;
            let y = work.bottom - ph - (24.0 * dpi_scale) as i32;
            let z_order = if cfg.always_on_top {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            let _ = SetWindowPos(
                self.hwnd,
                z_order,
                x.max(work.left),
                y.max(work.top),
                pw,
                ph,
                SWP_NOACTIVATE,
            );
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

    pub fn invalidate_rt(&mut self) {
        self.rt = None;
    }

    pub fn hit_test(&self, lx: f32, ly: f32) -> WidgetHover {
        if self.settings_btn.contains(lx, ly) {
            WidgetHover::SettingsBtn
        } else if self.pin_btn.contains(lx, ly) && self.pin_btn.w > 0.0 {
            WidgetHover::PinBtn
        } else {
            WidgetHover::Body
        }
    }

    pub fn render(
        &mut self,
        gfx: &GfxContext,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        pal: &ThemePalette,
        dpi_scale: f32,
    ) {
        if !cfg.show_widget || self.hwnd.0.is_null() {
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

        unsafe {
            rt.BeginDraw();
            let rt_ref: &ID2D1RenderTarget = &rt;
            let p = Painter::new(rt_ref, gfx);

            let radius = 8.0; // Matches Windows 11 native DWMWCP_ROUND radius nicely
            p.draw_glass_background(w, h, radius, pal, cfg.backdrop_mode, cfg.opacity_percent);

            self.settings_btn = RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
            self.pin_btn = RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };

            match cfg.layout_mode {
                LayoutMode::Pill => self.draw_pill(&p, w, h, cfg, snap, pal),
                LayoutMode::Card => self.draw_card(&p, w, h, cfg, snap, pal),
                LayoutMode::Graph => self.draw_graph(&p, w, h, cfg, snap, pal),
            }

            let hr = rt.EndDraw(None, None);
            if hr.is_err() {
                self.rt = None;
            }
        }
    }

    fn draw_pill(
        &mut self,
        p: &Painter,
        w: f32,
        h: f32,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        pal: &ThemePalette,
    ) {
        let mut x = 12.0;

        if cfg.show_net {
            let row_h = (h - 8.0) * 0.5;
            let up_s = cfg.format_speed(snap.up_bps);
            let dn_s = cfg.format_speed(snap.down_bps);

            p.draw_up_arrow(x + 5.0, 4.0 + row_h * 0.5, 7.5, pal.up_color);
            p.draw_text(&up_s, x + 13.0, 4.0, 91.0, row_h, FontRole::ValueMedium, pal.text_primary, TextAlign::Right);

            p.draw_down_arrow(x + 5.0, 4.0 + row_h * 1.5, 7.5, pal.down_color);
            p.draw_text(&dn_s, x + 13.0, 4.0 + row_h, 91.0, row_h, FontRole::ValueMedium, pal.text_primary, TextAlign::Right);
            x += 112.0;

            if cfg.show_sparkline {
                let sw = 48.0;
                let sh = h - 18.0;
                let sy = 9.0;
                let dn_vals: Vec<f32> = snap.hist_down.iter().skip(snap.hist_down.len().saturating_sub(28)).map(|&v| v as f32).collect();
                let up_vals: Vec<f32> = snap.hist_up.iter().skip(snap.hist_up.len().saturating_sub(28)).map(|&v| v as f32).collect();
                let max_v = dn_vals.iter().chain(up_vals.iter()).copied().fold(1024.0f32, f32::max);
                p.draw_sparkline(x, sy, sw, sh, &dn_vals, max_v, pal.down_color, 0.28, 1.35);
                p.draw_sparkline(x, sy, sw, sh, &up_vals, max_v, pal.up_color, 0.14, 1.15);
                x += sw + 10.0;
            }
        }

        let mut items: Vec<(&str, String, crate::theme::Rgba)> = Vec::new();
        if cfg.show_cpu {
            items.push(("CPU", format!("{:.0}%", snap.cpu_percent), pal.cpu_color));
        }
        if cfg.show_cpu_freq {
            items.push(("FRQ", format!("{:.1}G", snap.cpu_freq_ghz), pal.cpu_color));
        }
        if cfg.show_ram {
            items.push(("RAM", format!("{:.0}%", snap.ram_percent), pal.ram_color));
        }
        if cfg.show_gpu {
            let txt = if snap.gpu_available { format!("{:.0}%", snap.gpu_percent) } else { "-".into() };
            items.push(("GPU", txt, pal.gpu_color));
        }
        if cfg.show_disk {
            let txt = if snap.disk_available { format!("{:.0}%", snap.disk_percent) } else { "-".into() };
            items.push(("DSK", txt, pal.disk_color));
        }

        if !items.is_empty() && cfg.show_net {
            p.line(x - 2.0, 11.0, x - 2.0, h - 11.0, pal.separator, 1.0);
            x += 7.0;
        }

        for (label, val, col) in items {
            p.draw_text(label, x, 7.0, 48.0, 14.0, FontRole::Micro, col, TextAlign::Center);
            p.draw_text(&val, x, 20.0, 48.0, 21.0, FontRole::ValueMedium, pal.text_primary, TextAlign::Center);
            x += 58.0;
        }

        // Right-aligned crisp settings gear pill button
        let btn_s = 28.0;
        let bx = w - btn_s - 9.0;
        let by = (h - btn_s) * 0.5;
        self.settings_btn = RectF { x: bx, y: by, w: btn_s, h: btn_s };
        let bg_a = if self.hover == WidgetHover::SettingsBtn {
            1.0
        } else {
            0.35 * self.hover_alpha
        };
        if bg_a > 0.01 {
            p.fill_rounded(bx, by, btn_s, btn_s, 7.0, pal.hover_bg.with_alpha(pal.hover_bg.a * (0.4 + 0.9 * bg_a)));
        }
        let icon_col = if self.hover == WidgetHover::SettingsBtn {
            pal.text_primary
        } else {
            pal.text_secondary
        };
        p.draw_gear(bx + btn_s * 0.5, by + btn_s * 0.5, 6.8, icon_col);
    }

    fn draw_card(
        &mut self,
        p: &Painter,
        w: f32,
        h: f32,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        pal: &ThemePalette,
    ) {
        // Header row
        p.draw_text("Traffic Monitor", 13.0, 8.0, 128.0, 22.0, FontRole::CaptionBold, pal.text_secondary, TextAlign::Left);

        let pin_r = RectF { x: w - 58.0, y: 7.0, w: 22.0, h: 22.0 };
        let set_r = RectF { x: w - 32.0, y: 7.0, w: 22.0, h: 22.0 };
        self.pin_btn = pin_r;
        self.settings_btn = set_r;

        if self.hover == WidgetHover::PinBtn {
            p.fill_rounded(pin_r.x, pin_r.y, pin_r.w, pin_r.h, 5.0, pal.hover_bg);
        }
        let pin_col = if cfg.lock_position { pal.accent } else { pal.text_secondary };
        // Lock dot/ring indicator
        p.stroke_circle(pin_r.x + 11.0, pin_r.y + 11.0, 4.5, pin_col, 1.4);
        if cfg.lock_position {
            p.fill_circle(pin_r.x + 11.0, pin_r.y + 11.0, 2.1, pin_col);
        }

        if self.hover == WidgetHover::SettingsBtn {
            p.fill_rounded(set_r.x, set_r.y, set_r.w, set_r.h, 5.0, pal.hover_bg);
        }
        p.draw_gear(set_r.x + 11.0, set_r.y + 11.0, 5.8, if self.hover == WidgetHover::SettingsBtn { pal.text_primary } else { pal.text_secondary });

        p.line(12.0, 32.0, w - 12.0, 32.0, pal.separator, 1.0);

        let mut y = 38.0;
        let row_h = 26.0;

        if cfg.show_net {
            p.draw_up_arrow(19.0, y + row_h * 0.5, 8.0, pal.up_color);
            p.draw_text("Upload", 31.0, y, 63.0, row_h, FontRole::Caption, pal.text_secondary, TextAlign::Left);
            p.draw_text(&cfg.format_speed(snap.up_bps), 98.0, y, w - 110.0, row_h, FontRole::ValueMedium, pal.text_primary, TextAlign::Right);
            y += row_h;

            p.draw_down_arrow(19.0, y + row_h * 0.5, 8.0, pal.down_color);
            p.draw_text("Download", 31.0, y, 63.0, row_h, FontRole::Caption, pal.text_secondary, TextAlign::Left);
            p.draw_text(&cfg.format_speed(snap.down_bps), 98.0, y, w - 110.0, row_h, FontRole::ValueMedium, pal.text_primary, TextAlign::Right);
            y += row_h;

            if cfg.show_sparkline {
                let sw = w - 24.0;
                let sh = 26.0;
                p.fill_rounded(12.0, y + 2.0, sw, sh, 6.0, pal.surface_elevated);
                let dn_vals: Vec<f32> = snap.hist_down.iter().map(|&v| v as f32).collect();
                let up_vals: Vec<f32> = snap.hist_up.iter().map(|&v| v as f32).collect();
                let max_v = dn_vals.iter().chain(up_vals.iter()).copied().fold(1024.0f32, f32::max);
                p.draw_sparkline(14.0, y + 4.0, sw - 4.0, sh - 4.0, &dn_vals, max_v, pal.down_color, 0.28, 1.3);
                p.draw_sparkline(14.0, y + 4.0, sw - 4.0, sh - 4.0, &up_vals, max_v, pal.up_color, 0.14, 1.15);
                y += 34.0;
            }
        }

        let bar_row = |p: &Painter, ry: f32, label: &str, pct: f32, text: String, col: crate::theme::Rgba| {
            p.draw_text(label, 13.0, ry, 42.0, row_h, FontRole::CaptionBold, col, TextAlign::Left);
            p.draw_progress_bar(56.0, ry + 10.5, w - 122.0, 5.0, pct / 100.0, pal.surface_elevated, col);
            p.draw_text(&text, w - 62.0, ry, 50.0, row_h, FontRole::ValueMedium, pal.text_primary, TextAlign::Right);
        };

        if cfg.show_cpu {
            bar_row(p, y, "CPU", snap.cpu_percent, format!("{:.0}%", snap.cpu_percent), pal.cpu_color);
            y += row_h;
        }
        if cfg.show_cpu_freq {
            p.draw_text("Clock", 13.0, y, 60.0, row_h, FontRole::CaptionBold, pal.cpu_color, TextAlign::Left);
            p.draw_text(&format!("{:.2} GHz", snap.cpu_freq_ghz), 80.0, y, w - 92.0, row_h, FontRole::ValueMedium, pal.text_primary, TextAlign::Right);
            y += row_h;
        }
        if cfg.show_ram {
            bar_row(p, y, "RAM", snap.ram_percent, format!("{:.0}%", snap.ram_percent), pal.ram_color);
            y += row_h;
        }
        if cfg.show_gpu {
            let txt = if snap.gpu_available { format!("{:.0}%", snap.gpu_percent) } else { "-".into() };
            bar_row(p, y, "GPU", snap.gpu_percent, txt, pal.gpu_color);
            y += row_h;
        }
        if cfg.show_disk {
            let txt = if snap.disk_available { format!("{:.0}%", snap.disk_percent) } else { "-".into() };
            bar_row(p, y, "Disk", snap.disk_percent, txt, pal.disk_color);
            y += row_h;
        }

        if cfg.show_session_total {
            p.line(12.0, y + 1.0, w - 12.0, y + 1.0, pal.separator, 1.0);
            let txt = format!(
                "↑ {}   ↓ {}",
                crate::config::format_bytes(snap.session_up_bytes),
                crate::config::format_bytes(snap.session_down_bytes)
            );
            p.draw_text(&txt, 12.0, y + 3.0, w - 24.0, 20.0, FontRole::Micro, pal.text_tertiary, TextAlign::Center);
        }
        let _ = h;
    }

    fn draw_graph(
        &mut self,
        p: &Painter,
        w: f32,
        h: f32,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        pal: &ThemePalette,
    ) {
        // Header speed badges
        p.draw_up_arrow(16.0, 19.0, 8.0, pal.up_color);
        p.draw_text(&cfg.format_speed(snap.up_bps), 25.0, 7.0, 92.0, 24.0, FontRole::ValueMedium, pal.text_primary, TextAlign::Left);

        p.draw_down_arrow(120.0, 19.0, 8.0, pal.down_color);
        p.draw_text(&cfg.format_speed(snap.down_bps), 129.0, 7.0, 98.0, 24.0, FontRole::ValueMedium, pal.text_primary, TextAlign::Left);

        let set_r = RectF { x: w - 34.0, y: 8.0, w: 24.0, h: 24.0 };
        self.settings_btn = set_r;
        if self.hover == WidgetHover::SettingsBtn {
            p.fill_rounded(set_r.x, set_r.y, set_r.w, set_r.h, 6.0, pal.hover_bg);
        }
        p.draw_gear(set_r.x + 12.0, set_r.y + 12.0, 6.2, if self.hover == WidgetHover::SettingsBtn { pal.text_primary } else { pal.text_secondary });

        // Main smooth dual area graph
        let gx = 12.0;
        let gy = 38.0;
        let gw = w - 24.0;
        let gh = h - 78.0;
        p.fill_rounded(gx, gy, gw, gh, 8.0, pal.surface_elevated);
        p.stroke_rounded(gx + 0.5, gy + 0.5, gw - 1.0, gh - 1.0, 8.0, pal.border_subtle, 1.0);

        let dn_vals: Vec<f32> = snap.hist_down.iter().map(|&v| v as f32).collect();
        let up_vals: Vec<f32> = snap.hist_up.iter().map(|&v| v as f32).collect();
        let max_v = dn_vals.iter().chain(up_vals.iter()).copied().fold(2048.0f32, f32::max);

        // Subtle gridlines
        p.line(gx + 8.0, gy + gh * 0.33, gx + gw - 8.0, gy + gh * 0.33, pal.separator, 1.0);
        p.line(gx + 8.0, gy + gh * 0.66, gx + gw - 8.0, gy + gh * 0.66, pal.separator, 1.0);

        p.draw_sparkline(gx + 2.0, gy + 4.0, gw - 4.0, gh - 6.0, &dn_vals, max_v, pal.down_color, 0.30, 1.6);
        p.draw_sparkline(gx + 2.0, gy + 4.0, gw - 4.0, gh - 6.0, &up_vals, max_v, pal.up_color, 0.16, 1.4);

        p.draw_text(
            &format!("peak {}", cfg.format_speed(max_v as f64)),
            gx + 8.0,
            gy + 4.0,
            120.0,
            14.0,
            FontRole::Micro,
            pal.text_tertiary,
            TextAlign::Left,
        );

        // Bottom metric chips (respecting all Display Items toggles including FRQ)
        let cy = h - 32.0;
        let mut chips: Vec<(&str, String, crate::theme::Rgba)> = Vec::new();
        if cfg.show_cpu {
            chips.push(("CPU", format!("{:.0}%", snap.cpu_percent), pal.cpu_color));
        }
        if cfg.show_cpu_freq {
            chips.push(("FRQ", format!("{:.1}G", snap.cpu_freq_ghz), pal.cpu_color));
        }
        if cfg.show_ram {
            chips.push(("RAM", format!("{:.0}%", snap.ram_percent), pal.ram_color));
        }
        if cfg.show_gpu {
            chips.push(("GPU", if snap.gpu_available { format!("{:.0}%", snap.gpu_percent) } else { "-".into() }, pal.gpu_color));
        }
        if cfg.show_disk {
            chips.push(("DSK", if snap.disk_available { format!("{:.0}%", snap.disk_percent) } else { "-".into() }, pal.disk_color));
        }
        if !chips.is_empty() {
            let n = chips.len() as f32;
            let gap = 6.0;
            let cw = (gw - gap * (n - 1.0)) / n;
            for (i, (lbl, val, col)) in chips.iter().enumerate() {
                let cx = gx + i as f32 * (cw + gap);
                p.fill_rounded(cx, cy, cw, 22.0, 6.0, pal.surface_elevated);
                p.draw_text(lbl, cx + 5.0, cy, 23.0, 22.0, FontRole::Micro, *col, TextAlign::Left);
                p.draw_text(val, cx + 28.0, cy, cw - 33.0, 22.0, FontRole::CaptionBold, pal.text_primary, TextAlign::Right);
            }
        }
    }
}
