use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

pub const WM_TRAY_ICON: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 10;
const TRAY_ICON_UID: u32 = 1001;

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, is_dark_accent: bool) -> Self {
        let hicon = create_fluent_app_icon(is_dark_accent);
        Self {
            hwnd,
            hicon,
            added: false,
        }
    }

    pub fn show(&mut self, tooltip: &str) {
        let mut nid = self.build_nid(tooltip);
        unsafe {
            if !self.added {
                if Shell_NotifyIconW(NIM_ADD, &mut nid).as_bool() {
                    self.added = true;
                }
            } else {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
            }
        }
    }

    pub fn update_tooltip(&mut self, tooltip: &str) {
        if !self.added {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_UID,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        write_tip(&mut nid.szTip, tooltip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
        }
    }

    pub fn hide(&mut self) {
        if self.added {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_ICON_UID,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.added = false;
        }
    }

    fn build_nid(&self, tooltip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.hicon,
            ..Default::default()
        };
        write_tip(&mut nid.szTip, tooltip);
        nid
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.hide();
        unsafe {
            if !self.hicon.is_invalid() {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

fn write_tip(dst: &mut [u16; 128], text: &str) {
    dst.fill(0);
    for (i, ch) in text.encode_utf16().take(127).enumerate() {
        dst[i] = ch;
    }
}

/// Generates a crisp 32x32 ARGB Fluent-style rounded-square app icon with dual up/down arrows.
pub fn create_fluent_app_icon(dark_style: bool) -> HICON {
    const W: i32 = 32;
    const H: i32 = 32;
    let mut pixels = vec![0u32; (W * H) as usize];

    for y in 0..H {
        for x in 0..W {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            // Rounded square SDF centered at (16, 16), half-size 14, radius 8
            let dx = (fx - 16.0).abs() - (14.0 - 8.0);
            let dy = (fy - 16.0).abs() - (14.0 - 8.0);
            let outside = (dx.max(0.0).hypot(dy.max(0.0))) + dx.max(dy).min(0.0) - 8.0;
            let bg_cov = (0.5 - outside).clamp(0.0, 1.0);

            if bg_cov > 0.0 {
                // Smooth diagonal Fluent cyan->blue gradient
                let t = ((fx + fy) / 64.0).clamp(0.0, 1.0);
                let (r, g, b) = if dark_style {
                    (
                        (24.0 + (22.0 - 24.0) * t),
                        (142.0 + (82.0 - 142.0) * t),
                        (236.0 + (198.0 - 236.0) * t),
                    )
                } else {
                    (
                        (0.0 + (16.0) * t),
                        (120.0 + (188.0 - 120.0) * t),
                        (212.0 + (235.0 - 212.0) * t),
                    )
                };

                // Up arrow on left (x ≈ 11.5)
                let up_shaft = dist_segment(fx, fy, 11.5, 22.0, 11.5, 10.0);
                let up_l = dist_segment(fx, fy, 11.5, 10.0, 7.8, 14.0);
                let up_r = dist_segment(fx, fy, 11.5, 10.0, 15.2, 14.0);
                let up_d = up_shaft.min(up_l).min(up_r) - 1.35;
                let up_cov = (0.5 - up_d).clamp(0.0, 1.0);

                // Down arrow on right (x ≈ 20.5)
                let dn_shaft = dist_segment(fx, fy, 20.5, 10.0, 20.5, 22.0);
                let dn_l = dist_segment(fx, fy, 20.5, 22.0, 16.8, 18.0);
                let dn_r = dist_segment(fx, fy, 20.5, 22.0, 24.2, 18.0);
                let dn_d = dn_shaft.min(dn_l).min(dn_r) - 1.35;
                let dn_cov = (0.5 - dn_d).clamp(0.0, 1.0);

                let arrow_cov = up_cov.max(dn_cov);
                let (ar, ag, ab) = if up_cov >= dn_cov {
                    (255.0, 255.0, 255.0)
                } else {
                    (195.0, 255.0, 225.0)
                };

                let fr = (r * (1.0 - arrow_cov) + ar * arrow_cov) * bg_cov;
                let fg = (g * (1.0 - arrow_cov) + ag * arrow_cov) * bg_cov;
                let fb = (b * (1.0 - arrow_cov) + ab * arrow_cov) * bg_cov;
                let fa = bg_cov * 255.0;

                let a = fa.round().clamp(0.0, 255.0) as u32;
                let rr = fr.round().clamp(0.0, 255.0) as u32;
                let gg = fg.round().clamp(0.0, 255.0) as u32;
                let bb = fb.round().clamp(0.0, 255.0) as u32;
                // Top-down BGRA premultiplied
                pixels[(y * W + x) as usize] = (a << 24) | (rr << 16) | (gg << 8) | bb;
            }
        }
    }

    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: W,
                biHeight: -H, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color_bmp: HBITMAP =
            match CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(h) => h,
                Err(_) => return HICON::default(),
            };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(
                pixels.as_ptr(),
                bits as *mut u32,
                pixels.len(),
            );
        }
        let mask_bits = vec![0u8; ((W * H) / 8) as usize];
        let mask_bmp = CreateBitmap(W, H, 1, 1, Some(mask_bits.as_ptr() as *const _));
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        icon
    }
}

fn dist_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let c1 = wx * vx + wy * vy;
    if c1 <= 0.0 {
        return (px - ax).hypot(py - ay);
    }
    let c2 = vx * vx + vy * vy;
    if c2 <= c1 {
        return (px - bx).hypot(py - by);
    }
    let t = c1 / c2;
    let ex = ax + t * vx;
    let ey = ay + t * vy;
    (px - ex).hypot(py - ey)
}
