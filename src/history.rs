use crate::config::AppConfig;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DailyTraffic {
    pub up_bytes: u64,
    pub down_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HistoryStore {
    pub days: BTreeMap<String, DailyTraffic>,
    #[serde(skip)]
    dirty: bool,
    #[serde(skip)]
    ticks_since_save: u32,
}

impl HistoryStore {
    pub fn path() -> PathBuf {
        AppConfig::config_dir().join("history.json")
    }

    pub fn load() -> Self {
        if let Ok(text) = fs::read_to_string(Self::path()) {
            if let Ok(store) = serde_json::from_str::<HistoryStore>(&text) {
                return store;
            }
        }
        Self::default()
    }

    pub fn save(&mut self) {
        let dir = AppConfig::config_dir();
        let _ = fs::create_dir_all(&dir);
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let target = Self::path();
            let tmp = dir.join("history.json.tmp");
            if fs::write(&tmp, json).is_ok() {
                if fs::rename(&tmp, &target).is_err() {
                    let _ = fs::copy(&tmp, &target);
                    let _ = fs::remove_file(&tmp);
                }
                self.dirty = false;
                self.ticks_since_save = 0;
            }
        }
    }

    pub fn save_if_needed(&mut self, force: bool) {
        if !self.dirty {
            return;
        }
        self.ticks_since_save += 1;
        if force || self.ticks_since_save >= 15 {
            self.save();
        }
    }

    pub fn add_delta(&mut self, up_bytes: u64, down_bytes: u64) {
        if up_bytes == 0 && down_bytes == 0 {
            return;
        }
        let key = today_key();
        let entry = self.days.entry(key).or_default();
        entry.up_bytes = entry.up_bytes.saturating_add(up_bytes);
        entry.down_bytes = entry.down_bytes.saturating_add(down_bytes);
        self.dirty = true;
    }

    pub fn today(&self) -> DailyTraffic {
        self.days.get(&today_key()).cloned().unwrap_or_default()
    }

    pub fn last_n_days(&self, n: usize) -> Vec<(String, DailyTraffic)> {
        let st = unsafe { GetLocalTime() };
        let mut out = Vec::with_capacity(n);
        for offset in (0..n).rev() {
            let (y, m, d) = subtract_days(st.wYear as i32, st.wMonth as i32, st.wDay as i32, offset as i32);
            let key = format!("{:04}-{:02}-{:02}", y, m, d);
            let label = format!("{}/{}", m, d);
            let val = self.days.get(&key).cloned().unwrap_or_default();
            out.push((label, val));
        }
        out
    }

    pub fn sum_last_n_days(&self, n: usize) -> DailyTraffic {
        let mut total = DailyTraffic::default();
        for (_, d) in self.last_n_days(n) {
            total.up_bytes = total.up_bytes.saturating_add(d.up_bytes);
            total.down_bytes = total.down_bytes.saturating_add(d.down_bytes);
        }
        total
    }

    pub fn total_all_time(&self) -> DailyTraffic {
        let mut total = DailyTraffic::default();
        for d in self.days.values() {
            total.up_bytes = total.up_bytes.saturating_add(d.up_bytes);
            total.down_bytes = total.down_bytes.saturating_add(d.down_bytes);
        }
        total
    }

    pub fn reset_today(&mut self) {
        self.days.remove(&today_key());
        self.dirty = true;
        self.save();
    }

    pub fn clear_all(&mut self) {
        self.days.clear();
        self.dirty = true;
        self.save();
    }
}

pub fn today_key() -> String {
    let st: SYSTEMTIME = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
}

fn is_leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i32, m: i32) -> i32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn subtract_days(mut y: i32, mut m: i32, mut d: i32, mut delta: i32) -> (i32, i32, i32) {
    while delta > 0 {
        if d > delta {
            d -= delta;
            delta = 0;
        } else {
            delta -= d;
            m -= 1;
            if m == 0 {
                m = 12;
                y -= 1;
            }
            d = days_in_month(y, m);
        }
    }
    (y, m, d)
}
