use crate::config::{AppConfig, TaskbarAlign};
use crate::monitor::MetricsSnapshot;
use crate::render::{FontRole, GfxContext, Painter, TextAlign};
use crate::theme::{system_uses_dark_taskbar, Rgba, ThemePalette};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::{ID2D1DCRenderTarget, ID2D1RenderTarget};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetWindowLongW, GetWindowRect, IsWindow, SetParent, SetWindowLongW,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, GWL_STYLE, HWND_TOP, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WS_CHILD, WS_POPUP,
};

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

const TB_PAD_X: f32 = 6.0;
const TB_NET_W: f32 = 84.0;
const TB_COL_W: f32 = 64.0;
const TB_SEP_GAP: f32 = 9.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarMetric {
    Cpu,
    Ram,
    CpuFreq,
    Gpu,
    Disk,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskbarLayout {
    pub show_net: bool,
    pub extras: Vec<TaskbarMetric>,
    pub extra_cols: usize,
    pub net_w: f32,
    pub col_w: f32,
    pub sep_gap: f32,
    pub logical_w: f32,
}

/// Computes taskbar overlay columns and logical width from Display Items flags.
/// Both `reposition()` and `render()` share this helper so width and draw math never drift.
pub fn compute_taskbar_layout(cfg: &AppConfig) -> TaskbarLayout {
    let mut show_net = if cfg.taskbar_net_only {
        true
    } else {
        cfg.show_net
    };
    let mut extras = Vec::with_capacity(5);
    if !cfg.taskbar_net_only {
        if cfg.show_cpu {
            extras.push(TaskbarMetric::Cpu);
        }
        if cfg.show_ram {
            extras.push(TaskbarMetric::Ram);
        }
        if cfg.show_cpu_freq {
            extras.push(TaskbarMetric::CpuFreq);
        }
        if cfg.show_gpu {
            extras.push(TaskbarMetric::Gpu);
        }
        if cfg.show_disk {
            extras.push(TaskbarMetric::Disk);
        }
    }
    if !show_net && extras.is_empty() {
        // Never collapse to a 0-width overlay if all 6 Display Items are toggled off.
        show_net = true;
    }

    let extra_cols = (extras.len() + 1) / 2;
    let logical_w = if show_net && extra_cols == 0 {
        TB_PAD_X + TB_NET_W + TB_PAD_X
    } else if show_net {
        TB_PAD_X + TB_NET_W + extra_cols as f32 * (TB_SEP_GAP + TB_COL_W) + TB_PAD_X
    } else {
        TB_PAD_X + extra_cols as f32 * TB_COL_W + (extra_cols - 1) as f32 * TB_SEP_GAP + TB_PAD_X
    };

    TaskbarLayout {
        show_net,
        extras,
        extra_cols,
        net_w: TB_NET_W,
        col_w: TB_COL_W,
        sep_gap: TB_SEP_GAP,
        logical_w,
    }
}

pub struct TaskbarOverlay {
    pub hwnd: HWND,
    dc_rt: Option<ID2D1DCRenderTarget>,
    h_taskbar: HWND,
    h_notify: HWND,
    h_start: HWND,
    width: i32,
    height: i32,
    visible: bool,
    last_notify_left: i32,
    last_start_left: i32,
}

impl TaskbarOverlay {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            dc_rt: None,
            h_taskbar: HWND::default(),
            h_notify: HWND::default(),
            h_start: HWND::default(),
            width: 112,
            height: 40,
            visible: false,
            last_notify_left: -1,
            last_start_left: -1,
        }
    }

    pub fn dpi_scale(&self, fallback: f32) -> f32 {
        unsafe {
            if !self.h_taskbar.0.is_null() && IsWindow(self.h_taskbar).as_bool() {
                let dpi = GetDpiForWindow(self.h_taskbar);
                if dpi > 0 {
                    return dpi as f32 / 96.0;
                }
            }
        }
        fallback
    }

    pub fn attach_to_taskbar(&mut self) -> bool {
        unsafe {
            let cls = wide_null("Shell_TrayWnd");
            let tb = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()).unwrap_or_default();
            if tb.0.is_null() {
                return false;
            }
            let notify_cls = wide_null("TrayNotifyWnd");
            let start_cls = wide_null("Start");
            let notify = FindWindowExW(tb, HWND::default(), PCWSTR(notify_cls.as_ptr()), PCWSTR::null())
                .unwrap_or_default();
            let start = FindWindowExW(tb, HWND::default(), PCWSTR(start_cls.as_ptr()), PCWSTR::null())
                .unwrap_or_default();

            self.h_taskbar = tb;
            self.h_notify = notify;
            self.h_start = start;

            if !self.hwnd.0.is_null() && IsWindow(self.hwnd).as_bool() {
                let style = GetWindowLongW(self.hwnd, GWL_STYLE) as u32;
                let new_style = (style & !WS_POPUP.0) | WS_CHILD.0;
                if new_style != style {
                    SetWindowLongW(self.hwnd, GWL_STYLE, new_style as i32);
                }
                let _ = SetParent(self.hwnd, tb);
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            true
        }
    }

    pub fn set_visible(&mut self, show: bool, cfg: &AppConfig, dpi_scale: f32) {
        self.visible = show;
        unsafe {
            if !self.hwnd.0.is_null() && IsWindow(self.hwnd).as_bool() {
                if show {
                    if self.h_taskbar.0.is_null() || !IsWindow(self.h_taskbar).as_bool() {
                        self.attach_to_taskbar();
                    }
                    let d = self.dpi_scale(dpi_scale);
                    self.reposition(true, cfg, d);
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                } else {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
        }
    }

    pub fn reposition(&mut self, force: bool, cfg: &AppConfig, dpi_scale: f32) {
        if !self.visible {
            return;
        }
        unsafe {
            if self.h_taskbar.0.is_null() || !IsWindow(self.h_taskbar).as_bool() {
                if !self.attach_to_taskbar() {
                    return;
                }
            }
            let mut tb_rc = RECT::default();
            if GetWindowRect(self.h_taskbar, &mut tb_rc).is_err() {
                return;
            }
            let tb_w = tb_rc.right - tb_rc.left;
            let tb_h = (tb_rc.bottom - tb_rc.top).max(32);

            let mut notify_rc = RECT::default();
            let has_notify = !self.h_notify.0.is_null()
                && GetWindowRect(self.h_notify, &mut notify_rc).is_ok();
            let mut start_rc = RECT::default();
            let has_start = !self.h_start.0.is_null()
                && GetWindowRect(self.h_start, &mut start_rc).is_ok();

            let notify_left = if has_notify && notify_rc.left > tb_rc.left {
                notify_rc.left - tb_rc.left
            } else {
                tb_w - (110.0 * dpi_scale) as i32
            };
            let start_left = if has_start {
                start_rc.left - tb_rc.left
            } else {
                tb_w / 2 - 120
            };

            let layout = compute_taskbar_layout(cfg);
            let w_logical = layout.logical_w;
            let w = (w_logical * dpi_scale).round() as i32;
            let h = (tb_h - (6.0 * dpi_scale).round() as i32).clamp(28, tb_h);

            if !force
                && w == self.width
                && h == self.height
                && notify_left == self.last_notify_left
                && start_left == self.last_start_left
            {
                return;
            }

            self.width = w;
            self.height = h;
            self.last_notify_left = notify_left;
            self.last_start_left = start_left;

            let x = match cfg.taskbar_align {
                TaskbarAlign::RightTray => (notify_left - w - (6.0 * dpi_scale) as i32).max(4),
                TaskbarAlign::LeftEdge => {
                    // Check taskbar alignment registry if centered vs left
                    let center = is_taskbar_centered();
                    if center {
                        let widgets_shown = is_widgets_shown();
                        if widgets_shown {
                            (160.0 * dpi_scale) as i32
                        } else {
                            (10.0 * dpi_scale) as i32
                        }
                    } else {
                        (notify_left - w - (6.0 * dpi_scale) as i32).max(4)
                    }
                }
            };
            let y = (tb_h - h) / 2;

            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOP,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    pub fn render(
        &mut self,
        gfx: &GfxContext,
        cfg: &AppConfig,
        snap: &MetricsSnapshot,
        fallback_dpi_scale: f32,
        hovered: bool,
    ) {
        if !self.visible || self.hwnd.0.is_null() {
            return;
        }
        let dpi_scale = self.dpi_scale(fallback_dpi_scale);
        self.reposition(false, cfg, dpi_scale);

        let w = self.width.max(1);
        let h = self.height.max(1);
        let is_dark = system_uses_dark_taskbar();
        let pal = ThemePalette::build(is_dark, cfg.accent_index);

        unsafe {
            let screen_dc = GetDC(HWND::default());
            let mem_dc: HDC = CreateCompatibleDC(screen_dc);
            if mem_dc.0.is_null() {
                let _ = ReleaseDC(HWND::default(), screen_dc);
                return;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let hbmp: HBITMAP = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(_) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(HWND::default(), screen_dc);
                    return;
                }
            };
            let old = SelectObject(mem_dc, hbmp);

            if self.dc_rt.is_none() {
                self.dc_rt = gfx.create_dc_target().ok();
            }
            if let Some(dc_rt) = self.dc_rt.clone() {
                let rc = RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };
                if dc_rt.BindDC(mem_dc, &rc).is_ok() {
                    let dpi = 96.0 * dpi_scale;
                    dc_rt.SetDpi(dpi, dpi);
                    let lw = w as f32 / dpi_scale;
                    let lh = h as f32 / dpi_scale;

                    dc_rt.BeginDraw();
                    let rt_ref: &ID2D1RenderTarget = &dc_rt;
                    let p = Painter::new(rt_ref, gfx);

                    // Transparent background with subtle hover pill matching Windows 11 taskbar!
                    p.clear(Rgba::new(0.0, 0.0, 0.0, 0.0));
                    if hovered {
                        let hbg = if is_dark {
                            Rgba::new(1.0, 1.0, 1.0, 0.09)
                        } else {
                            Rgba::new(1.0, 1.0, 1.0, 0.55)
                        };
                        p.fill_rounded(0.5, 0.5, lw - 1.0, lh - 1.0, 5.0, hbg);
                        p.stroke_rounded(0.5, 0.5, lw - 1.0, lh - 1.0, 5.0, pal.border_subtle, 1.0);
                    } else {
                        // Tiny alpha floor (1/255) ensures reliable hit testing on the taskbar pill
                        p.fill_rounded(0.0, 0.0, lw, lh, 5.0, Rgba::new(0.0, 0.0, 0.0, 0.006));
                    }

                    let row_h = lh * 0.5;
                    let layout = compute_taskbar_layout(cfg);
                    let mut x = TB_PAD_X;

                    if layout.show_net {
                        let up_s = cfg.format_speed(snap.up_bps);
                        let dn_s = cfg.format_speed(snap.down_bps);

                        p.draw_up_arrow(x + 5.0, row_h * 0.5 + 1.0, 7.5, pal.up_color);
                        p.draw_text(
                            &up_s,
                            x + 12.0,
                            1.0,
                            layout.net_w - 13.0,
                            row_h - 1.0,
                            FontRole::Taskbar,
                            pal.text_primary,
                            TextAlign::Right,
                        );

                        p.draw_down_arrow(x + 5.0, row_h * 1.5 - 1.0, 7.5, pal.down_color);
                        p.draw_text(
                            &dn_s,
                            x + 12.0,
                            row_h - 1.0,
                            layout.net_w - 13.0,
                            row_h - 1.0,
                            FontRole::Taskbar,
                            pal.text_primary,
                            TextAlign::Right,
                        );
                        x += layout.net_w;
                    }

                    let draw_metric_row = |m: TaskbarMetric, cx: f32, ry: f32| {
                        let (lbl, col, val) = match m {
                            TaskbarMetric::Cpu => ("CPU", pal.cpu_color, format!("{:.0}%", snap.cpu_percent)),
                            TaskbarMetric::Ram => ("RAM", pal.ram_color, format!("{:.0}%", snap.ram_percent)),
                            TaskbarMetric::CpuFreq => ("FRQ", pal.cpu_color, format!("{:.1}G", snap.cpu_freq_ghz)),
                            TaskbarMetric::Gpu => (
                                "GPU",
                                pal.gpu_color,
                                if snap.gpu_available {
                                    format!("{:.0}%", snap.gpu_percent)
                                } else {
                                    "-".into()
                                },
                            ),
                            TaskbarMetric::Disk => (
                                "DSK",
                                pal.disk_color,
                                if snap.disk_available {
                                    format!("{:.0}%", snap.disk_percent)
                                } else {
                                    "-".into()
                                },
                            ),
                        };
                        p.draw_text(lbl, cx, ry, 24.0, row_h - 1.0, FontRole::TaskbarSmall, col, TextAlign::Left);
                        p.draw_text(&val, cx + 25.0, ry, layout.col_w - 25.0, row_h - 1.0, FontRole::Taskbar, pal.text_primary, TextAlign::Right);
                    };

                    for (col_idx, chunk) in layout.extras.chunks(2).enumerate() {
                        if layout.show_net || col_idx > 0 {
                            let sep_x = x + layout.sep_gap * 0.5;
                            p.line(sep_x, 6.0, sep_x, lh - 6.0, pal.separator, 1.0);
                            x += layout.sep_gap;
                        }
                        if chunk.len() == 1 {
                            let cy = (lh - (row_h - 1.0)) * 0.5;
                            draw_metric_row(chunk[0], x, cy);
                        } else {
                            draw_metric_row(chunk[0], x, 1.0);
                            draw_metric_row(chunk[1], x, row_h - 1.0);
                        }
                        x += layout.col_w;
                    }

                    if dc_rt.EndDraw(None, None).is_err() {
                        self.dc_rt = None;
                    }
                }
            }

            let pt_src = POINT { x: 0, y: 0 };
            let sz = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                screen_dc,
                None,
                Some(&sz),
                mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(hbmp);
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
        }
    }
}

fn is_taskbar_centered() -> bool {
    read_adv_dword("TaskbarAl").map(|v| v != 0).unwrap_or(true)
}

fn is_widgets_shown() -> bool {
    read_adv_dword("TaskbarDa").map(|v| v != 0).unwrap_or(true)
}

fn read_adv_dword(name: &str) -> Option<u32> {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    unsafe {
        let mut hkey = HKEY::default();
        let sub = wide_null("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced");
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let nm = wide_null(name);
        let mut val = 0u32;
        let mut sz = 4u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(nm.as_ptr()),
            None,
            None,
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut sz),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if ok { Some(val) } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with(net: bool, cpu: bool, freq: bool, ram: bool, gpu: bool, disk: bool, net_only: bool) -> AppConfig {
        AppConfig {
            show_net: net,
            show_cpu: cpu,
            show_cpu_freq: freq,
            show_ram: ram,
            show_gpu: gpu,
            show_disk: disk,
            taskbar_net_only: net_only,
            ..AppConfig::default()
        }
    }

    #[test]
    fn taskbar_layout_all_six_items_packs_three_columns() {
        let l = compute_taskbar_layout(&cfg_with(true, true, true, true, true, true, false));
        assert!(l.show_net);
        assert_eq!(
            l.extras,
            vec![
                TaskbarMetric::Cpu,
                TaskbarMetric::Ram,
                TaskbarMetric::CpuFreq,
                TaskbarMetric::Gpu,
                TaskbarMetric::Disk,
            ]
        );
        assert_eq!(l.extra_cols, 3);
        assert_eq!(l.logical_w, 315.0);
    }

    #[test]
    fn taskbar_layout_net_only_override_and_zero_fallback() {
        let net_only = compute_taskbar_layout(&cfg_with(true, true, true, true, true, true, true));
        assert!(net_only.show_net);
        assert!(net_only.extras.is_empty());
        assert_eq!(net_only.extra_cols, 0);
        assert_eq!(net_only.logical_w, 96.0);

        let all_off = compute_taskbar_layout(&cfg_with(false, false, false, false, false, false, false));
        assert!(all_off.show_net);
        assert_eq!(all_off.logical_w, 96.0);
    }

    #[test]
    fn taskbar_layout_subset_and_no_net_widths() {
        let net_cpu_ram = compute_taskbar_layout(&cfg_with(true, true, false, true, false, false, false));
        assert_eq!(net_cpu_ram.extra_cols, 1);
        assert_eq!(net_cpu_ram.logical_w, 169.0);

        let net_three = compute_taskbar_layout(&cfg_with(true, true, true, true, false, false, false));
        assert_eq!(net_three.extra_cols, 2);
        assert_eq!(net_three.logical_w, 242.0);

        let extras_only = compute_taskbar_layout(&cfg_with(false, true, false, false, true, false, false));
        assert!(!extras_only.show_net);
        assert_eq!(extras_only.extra_cols, 1);
        assert_eq!(extras_only.logical_w, 76.0);

        let extras_two_cols = compute_taskbar_layout(&cfg_with(false, true, true, true, true, false, false));
        assert!(!extras_two_cols.show_net);
        assert_eq!(extras_two_cols.extra_cols, 2);
        assert_eq!(extras_two_cols.logical_w, 149.0);
    }
}
