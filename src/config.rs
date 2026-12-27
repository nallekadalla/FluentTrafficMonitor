use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::System => "System",
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutMode {
    Pill,
    Card,
    Graph,
}

impl LayoutMode {
    pub fn label(self) -> &'static str {
        match self {
            LayoutMode::Pill => "Pill Bar",
            LayoutMode::Card => "Card",
            LayoutMode::Graph => "Graph",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackdropMode {
    Acrylic,
    Mica,
    Solid,
}

impl BackdropMode {
    pub fn label(self) -> &'static str {
        match self {
            BackdropMode::Acrylic => "Acrylic",
            BackdropMode::Mica => "Mica",
            BackdropMode::Solid => "Solid",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpeedUnit {
    Bytes,
    Bits,
}

impl SpeedUnit {
    pub fn label(self) -> &'static str {
        match self {
            SpeedUnit::Bytes => "B/s",
            SpeedUnit::Bits => "bps",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpeedPrecision {
    Auto,
    KB,
    MB,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskbarAlign {
    RightTray,
    LeftEdge,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme_mode: ThemeMode,
    pub layout_mode: LayoutMode,
    pub backdrop_mode: BackdropMode,
    pub accent_index: usize,
    pub opacity_percent: u8,
    pub always_on_top: bool,
    pub lock_position: bool,
    pub click_through: bool,
    pub show_sparkline: bool,
    pub show_widget: bool,
    pub show_tray_icon: bool,
    pub taskbar_enabled: bool,
    pub taskbar_align: TaskbarAlign,
    pub taskbar_show_cpu_ram: bool,
    pub widget_x: i32,
    pub widget_y: i32,
    pub widget_pos_saved: bool,

    // Adapter: empty string = Auto (most active)
    pub selected_adapter: String,

    // Display items
    pub show_net: bool,
    pub show_cpu: bool,
    pub show_cpu_freq: bool,
    pub show_ram: bool,
    pub show_gpu: bool,
    pub show_disk: bool,

    // Units & polling
    pub speed_unit: SpeedUnit,
    pub speed_precision: SpeedPrecision,
    pub refresh_ms: u32,
    pub compact_labels: bool,
    pub show_session_total: bool,

    // Startup
    pub launch_at_startup: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            layout_mode: LayoutMode::Pill,
            backdrop_mode: BackdropMode::Acrylic,
            accent_index: 0, // Fluent Blue
            opacity_percent: 88,
            always_on_top: true,
            lock_position: false,
            click_through: false,
            show_sparkline: true,
            show_widget: true,
            show_tray_icon: true,
            taskbar_enabled: false,
            taskbar_align: TaskbarAlign::RightTray,
            taskbar_show_cpu_ram: false,
            widget_x: 0,
            widget_y: 0,
            widget_pos_saved: false,
            selected_adapter: String::new(),
            show_net: true,
            show_cpu: true,
            show_cpu_freq: false,
            show_ram: true,
            show_gpu: false,
            show_disk: false,
            speed_unit: SpeedUnit::Bytes,
            speed_precision: SpeedPrecision::Auto,
            refresh_ms: 1000,
            compact_labels: true,
            show_session_total: false,
            launch_at_startup: false,
        }
    }
}

impl AppConfig {
    pub fn config_dir() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("FluentTrafficMonitor")
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(data) = fs::read_to_string(path) {
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&data) {
                cfg.opacity_percent = cfg.opacity_percent.clamp(45, 100);
                if cfg.accent_index >= ACCENT_PRESETS.len() {
                    cfg.accent_index = 0;
                }
                if !matches!(cfg.refresh_ms, 500 | 1000 | 2000) {
                    cfg.refresh_ms = 1000;
                }
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let dir = Self::config_dir();
        let _ = fs::create_dir_all(&dir);
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let target = Self::config_path();
            let tmp = dir.join("config.json.tmp");
            if fs::write(&tmp, json).is_ok() {
                if fs::rename(&tmp, &target).is_err() {
                    let _ = fs::copy(&tmp, &target);
                    let _ = fs::remove_file(&tmp);
                }
            }
        }
    }

    pub fn visible_item_count(&self) -> usize {
        [
            self.show_net,
            self.show_cpu,
            self.show_cpu_freq,
            self.show_ram,
            self.show_gpu,
            self.show_disk,
        ]
        .iter()
        .filter(|&&v| v)
        .count()
    }

    pub fn format_speed(&self, bytes_per_sec: f64) -> String {
        let is_bytes = matches!(self.speed_unit, SpeedUnit::Bytes);
        let raw = if bytes_per_sec.is_finite() { bytes_per_sec.max(0.0) } else { 0.0 };
        let val = if is_bytes { raw } else { raw * 8.0 };
        let factor = if is_bytes { 1024.0 } else { 1000.0 };
        let compact = self.compact_labels;

        match self.speed_precision {
            SpeedPrecision::KB => {
                let k = val / factor;
                let p = match (is_bytes, compact) {
                    (true, true) => "K/s",
                    (true, false) => "KB/s",
                    (false, true) => "Kb/s",
                    (false, false) => "Kbps",
                };
                if k >= 100.0 {
                    format!("{:.0} {}", k, p)
                } else {
                    format!("{:.1} {}", k, p)
                }
            }
            SpeedPrecision::MB => {
                let m = val / (factor * factor);
                let p = match (is_bytes, compact) {
                    (true, true) => "M/s",
                    (true, false) => "MB/s",
                    (false, true) => "Mb/s",
                    (false, false) => "Mbps",
                };
                format!("{:.2} {}", m, p)
            }
            SpeedPrecision::Auto => {
                if val < factor * 0.98 {
                    let p = if is_bytes { "B/s" } else { "bps" };
                    format!("{:.0} {}", val, p)
                } else if val < factor * factor * 0.98 {
                    let k = val / factor;
                    let p = match (is_bytes, compact) {
                        (true, true) => "K/s",
                        (true, false) => "KB/s",
                        (false, true) => "Kb/s",
                        (false, false) => "Kbps",
                    };
                    if k >= 100.0 {
                        format!("{:.0} {}", k, p)
                    } else {
                        format!("{:.1} {}", k, p)
                    }
                } else if val < factor * factor * factor * 0.98 {
                    let m = val / (factor * factor);
                    let p = match (is_bytes, compact) {
                        (true, true) => "M/s",
                        (true, false) => "MB/s",
                        (false, true) => "Mb/s",
                        (false, false) => "Mbps",
                    };
                    if m >= 100.0 {
                        format!("{:.0} {}", m, p)
                    } else if m >= 10.0 {
                        format!("{:.1} {}", m, p)
                    } else {
                        format!("{:.2} {}", m, p)
                    }
                } else {
                    let g = val / (factor * factor * factor);
                    let p = match (is_bytes, compact) {
                        (true, true) => "G/s",
                        (true, false) => "GB/s",
                        (false, true) => "Gb/s",
                        (false, false) => "Gbps",
                    };
                    format!("{:.2} {}", g, p)
                }
            }
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b < KB {
        format!("{} B", bytes)
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AccentPreset {
    #[allow(dead_code)]
    pub name: &'static str,
    pub dark_rgb: u32,
    pub light_rgb: u32,
}

pub const ACCENT_PRESETS: [AccentPreset; 6] = [
    AccentPreset { name: "Fluent Blue", dark_rgb: 0x60CDFF, light_rgb: 0x0067C0 },
    AccentPreset { name: "Sky Cyan",    dark_rgb: 0x3AD7E8, light_rgb: 0x007A8C },
    AccentPreset { name: "Iris",        dark_rgb: 0xA89BFF, light_rgb: 0x5B49D6 },
    AccentPreset { name: "Emerald",     dark_rgb: 0x4CE09B, light_rgb: 0x0F7B4E },
    AccentPreset { name: "Amber",       dark_rgb: 0xF7B955, light_rgb: 0xB86200 },
    AccentPreset { name: "Coral",       dark_rgb: 0xFF7B93, light_rgb: 0xC42B52 },
];
