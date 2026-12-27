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

            let w_logical = if cfg.taskbar_show_cpu_ram { 166.0 } else { 94.0 };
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
                    let up_s = cfg.format_speed(snap.up_bps);
                    let dn_s = cfg.format_speed(snap.down_bps);

                    let net_w = if cfg.taskbar_show_cpu_ram { 86.0 } else { lw - 4.0 };
                    p.draw_up_arrow(11.0, row_h * 0.5 + 1.0, 7.5, pal.up_color);
                    p.draw_text(&up_s, 18.0, 1.0, net_w - 20.0, row_h - 1.0, FontRole::Taskbar, pal.text_primary, TextAlign::Right);

                    p.draw_down_arrow(11.0, row_h * 1.5 - 1.0, 7.5, pal.down_color);
                    p.draw_text(&dn_s, 18.0, row_h - 1.0, net_w - 20.0, row_h - 1.0, FontRole::Taskbar, pal.text_primary, TextAlign::Right);

                    if cfg.taskbar_show_cpu_ram {
                        let sep_x = net_w + 4.0;
                        p.line(sep_x, 6.0, sep_x, lh - 6.0, pal.separator, 1.0);

                        let rx = sep_x + 7.0;
                        let rw = lw - rx - 6.0;
                        p.draw_text("CPU", rx, 1.0, 26.0, row_h - 1.0, FontRole::TaskbarSmall, pal.cpu_color, TextAlign::Left);
                        p.draw_text(&format!("{:.0}%", snap.cpu_percent), rx + 27.0, 1.0, rw - 27.0, row_h - 1.0, FontRole::Taskbar, pal.text_primary, TextAlign::Right);

                        p.draw_text("RAM", rx, row_h - 1.0, 26.0, row_h - 1.0, FontRole::TaskbarSmall, pal.ram_color, TextAlign::Left);
                        p.draw_text(&format!("{:.0}%", snap.ram_percent), rx + 27.0, row_h - 1.0, rw - 27.0, row_h - 1.0, FontRole::Taskbar, pal.text_primary, TextAlign::Right);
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
