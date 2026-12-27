use crate::config::{ACCENT_PRESETS, BackdropMode, ThemeMode};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWM_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
    DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows::Win32::UI::Controls::MARGINS;

#[derive(Debug, Clone, Copy)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: u32, a: f32) -> Self {
        let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
        let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
        let b = (hex & 0xFF) as f32 / 255.0;
        Self { r, g, b, a }
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self { a: a.clamp(0.0, 1.0), ..self }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    pub fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub surface_tint: Rgba,       // Translucent glass tint over DWM Acrylic/Mica
    pub surface_solid: Rgba,      // Opaque fallback when BackdropMode::Solid
    pub surface_elevated: Rgba,   // Subtle cards / tiles inside popup
    pub border_outer: Rgba,       // Crisp 1px glass hairline
    pub border_subtle: Rgba,      // Inner tile border
    pub separator: Rgba,          // Menu divider
    pub hover_bg: Rgba,           // Row / icon button hover pill
    pub active_bg: Rgba,          // Selected tile/pill background
    pub active_border: Rgba,      // Selected tile/pill border
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_tertiary: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub up_color: Rgba,           // Upload speed / sparkline
    pub down_color: Rgba,         // Download speed / sparkline
    pub cpu_color: Rgba,
    pub ram_color: Rgba,
    pub gpu_color: Rgba,
    pub disk_color: Rgba,
    pub danger: Rgba,
    pub switch_off_bg: Rgba,
    pub switch_knob: Rgba,
    pub tooltip_bg: Rgba,
    pub tooltip_border: Rgba,
}

impl ThemePalette {
    pub fn build(is_dark: bool, accent_index: usize) -> Self {
        let preset = ACCENT_PRESETS[accent_index.min(ACCENT_PRESETS.len() - 1)];
        let accent = if is_dark {
            Rgba::from_hex(preset.dark_rgb, 1.0)
        } else {
            Rgba::from_hex(preset.light_rgb, 1.0)
        };

        if is_dark {
            Self {
                is_dark: true,
                surface_tint: Rgba::from_hex(0x16161C, 0.64),
                surface_solid: Rgba::from_hex(0x1B1B1F, 1.0),
                surface_elevated: Rgba::new(1.0, 1.0, 1.0, 0.065),
                border_outer: Rgba::new(1.0, 1.0, 1.0, 0.14),
                border_subtle: Rgba::new(1.0, 1.0, 1.0, 0.09),
                separator: Rgba::new(1.0, 1.0, 1.0, 0.08),
                hover_bg: Rgba::new(1.0, 1.0, 1.0, 0.09),
                active_bg: Rgba::new(1.0, 1.0, 1.0, 0.16),
                active_border: Rgba::new(1.0, 1.0, 1.0, 0.28),
                text_primary: Rgba::from_hex(0xF5F6FA, 1.0),
                text_secondary: Rgba::from_hex(0xB9BCC8, 1.0),
                text_tertiary: Rgba::from_hex(0x989DAC, 1.0),
                accent,
                accent_soft: accent.with_alpha(0.22),
                up_color: Rgba::from_hex(0x52D1FF, 1.0),
                down_color: Rgba::from_hex(0x4EE09C, 1.0),
                cpu_color: Rgba::from_hex(0xFF9F5A, 1.0),
                ram_color: Rgba::from_hex(0xB39DFF, 1.0),
                gpu_color: Rgba::from_hex(0xFF7B93, 1.0),
                disk_color: Rgba::from_hex(0xF7D154, 1.0),
                danger: Rgba::from_hex(0xFF6B6B, 1.0),
                switch_off_bg: Rgba::new(1.0, 1.0, 1.0, 0.16),
                switch_knob: Rgba::from_hex(0xFFFFFF, 1.0),
                tooltip_bg: Rgba::from_hex(0x1E1E24, 0.94),
                tooltip_border: Rgba::new(1.0, 1.0, 1.0, 0.16),
            }
        } else {
            Self {
                is_dark: false,
                surface_tint: Rgba::from_hex(0xF3F4F8, 0.70),
                surface_solid: Rgba::from_hex(0xF5F6F9, 1.0),
                surface_elevated: Rgba::new(0.0, 0.0, 0.0, 0.045),
                border_outer: Rgba::new(0.0, 0.0, 0.0, 0.11),
                border_subtle: Rgba::new(0.0, 0.0, 0.0, 0.07),
                separator: Rgba::new(0.0, 0.0, 0.0, 0.08),
                hover_bg: Rgba::new(0.0, 0.0, 0.0, 0.06),
                active_bg: Rgba::new(1.0, 1.0, 1.0, 0.85),
                active_border: Rgba::new(0.0, 0.0, 0.0, 0.14),
                text_primary: Rgba::from_hex(0x16181F, 1.0),
                text_secondary: Rgba::from_hex(0x464B59, 1.0),
                text_tertiary: Rgba::from_hex(0x5E6474, 1.0),
                accent,
                accent_soft: accent.with_alpha(0.16),
                up_color: Rgba::from_hex(0x0072C6, 1.0),
                down_color: Rgba::from_hex(0x0F7B4E, 1.0),
                cpu_color: Rgba::from_hex(0xC95A00, 1.0),
                ram_color: Rgba::from_hex(0x6144C7, 1.0),
                gpu_color: Rgba::from_hex(0xC42B52, 1.0),
                disk_color: Rgba::from_hex(0x9E7300, 1.0),
                danger: Rgba::from_hex(0xC42B2B, 1.0),
                switch_off_bg: Rgba::new(0.0, 0.0, 0.0, 0.14),
                switch_knob: Rgba::from_hex(0xFFFFFF, 1.0),
                tooltip_bg: Rgba::from_hex(0xFFFFFF, 0.96),
                tooltip_border: Rgba::new(0.0, 0.0, 0.0, 0.12),
            }
        }
    }

    pub fn lerp(a: Self, b: Self, t: f32) -> Self {
        Self {
            is_dark: if t >= 0.5 { b.is_dark } else { a.is_dark },
            surface_tint: a.surface_tint.lerp(b.surface_tint, t),
            surface_solid: a.surface_solid.lerp(b.surface_solid, t),
            surface_elevated: a.surface_elevated.lerp(b.surface_elevated, t),
            border_outer: a.border_outer.lerp(b.border_outer, t),
            border_subtle: a.border_subtle.lerp(b.border_subtle, t),
            separator: a.separator.lerp(b.separator, t),
            hover_bg: a.hover_bg.lerp(b.hover_bg, t),
            active_bg: a.active_bg.lerp(b.active_bg, t),
            active_border: a.active_border.lerp(b.active_border, t),
            text_primary: a.text_primary.lerp(b.text_primary, t),
            text_secondary: a.text_secondary.lerp(b.text_secondary, t),
            text_tertiary: a.text_tertiary.lerp(b.text_tertiary, t),
            accent: a.accent.lerp(b.accent, t),
            accent_soft: a.accent_soft.lerp(b.accent_soft, t),
            up_color: a.up_color.lerp(b.up_color, t),
            down_color: a.down_color.lerp(b.down_color, t),
            cpu_color: a.cpu_color.lerp(b.cpu_color, t),
            ram_color: a.ram_color.lerp(b.ram_color, t),
            gpu_color: a.gpu_color.lerp(b.gpu_color, t),
            disk_color: a.disk_color.lerp(b.disk_color, t),
            danger: a.danger.lerp(b.danger, t),
            switch_off_bg: a.switch_off_bg.lerp(b.switch_off_bg, t),
            switch_knob: a.switch_knob.lerp(b.switch_knob, t),
            tooltip_bg: a.tooltip_bg.lerp(b.tooltip_bg, t),
            tooltip_border: a.tooltip_border.lerp(b.tooltip_border, t),
        }
    }
}

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn read_personalize_dword(name: &str) -> Option<u32> {
    unsafe {
        let mut hkey = HKEY::default();
        let subkey = wide_null("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey).is_err()
        {
            return None;
        }
        let val_name = wide_null(name);
        let mut data: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let res = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if res.is_ok() {
            Some(data)
        } else {
            None
        }
    }
}

pub fn system_uses_dark_apps() -> bool {
    // AppsUseLightTheme: 0 = dark, 1 = light
    read_personalize_dword("AppsUseLightTheme").map(|v| v == 0).unwrap_or(true)
}

pub fn system_uses_dark_taskbar() -> bool {
    // SystemUsesLightTheme: 0 = dark, 1 = light
    read_personalize_dword("SystemUsesLightTheme").map(|v| v == 0).unwrap_or(true)
}

pub fn resolve_is_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::System => system_uses_dark_apps(),
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
    }
}

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut core::ffi::c_void,
    cb_data: usize,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

fn apply_legacy_acrylic(hwnd: HWND, enable: bool, is_dark: bool, opacity_percent: u8) {
    unsafe {
        let Ok(user32) = GetModuleHandleA(windows::core::s!("user32.dll")) else {
            return;
        };
        let Some(proc) = GetProcAddress(user32, windows::core::s!("SetWindowCompositionAttribute"))
        else {
            return;
        };
        let func: SetWindowCompositionAttributeFn = std::mem::transmute(proc);
        let alpha = ((opacity_percent as f32 / 100.0) * 180.0).clamp(0.0, 220.0) as u32;
        // ABGR color format
        let bgr = if is_dark { 0x181414u32 } else { 0xF8F5F4u32 };
        let mut policy = AccentPolicy {
            accent_state: if enable { ACCENT_ENABLE_ACRYLICBLURBEHIND } else { ACCENT_DISABLED },
            accent_flags: if enable { 2 } else { 0 },
            gradient_color: (alpha << 24) | bgr,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttribData {
            attrib: WCA_ACCENT_POLICY,
            pv_data: &mut policy as *mut _ as *mut core::ffi::c_void,
            cb_data: std::mem::size_of::<AccentPolicy>(),
        };
        let _ = func(hwnd, &mut data);
    }
}

/// Applies Windows 11 native rounded corners, dark/light immersive mode, and Acrylic/Mica backdrop.
pub fn apply_dwm_glass(hwnd: HWND, is_dark: bool, backdrop: BackdropMode, opacity_percent: u8) {
    unsafe {
        // Extend frame across entire client area so DWM draws the backdrop + shadow cleanly.
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        // Native Windows 11 rounded corners
        let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );

        // Sync DWM dark/light mode for Acrylic/Mica tinting
        let dark_val: i32 = if is_dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );

        // Windows 11 22H2+ native system backdrop
        let dwm_backdrop: DWM_SYSTEMBACKDROP_TYPE = match backdrop {
            BackdropMode::Acrylic => DWMSBT_TRANSIENTWINDOW,
            BackdropMode::Mica => DWMSBT_MAINWINDOW,
            BackdropMode::Solid => DWMSBT_NONE,
        };
        let hr = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &dwm_backdrop as *const _ as *const _,
            std::mem::size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        );

        if hr.is_err() {
            // Fallback for older Win11 / Win10 builds
            apply_legacy_acrylic(
                hwnd,
                matches!(backdrop, BackdropMode::Acrylic | BackdropMode::Mica),
                is_dark,
                opacity_percent,
            );
        } else {
            // Clear any prior accent policy when using native DWM backdrop
            apply_legacy_acrylic(hwnd, false, is_dark, opacity_percent);
        }
    }
}
