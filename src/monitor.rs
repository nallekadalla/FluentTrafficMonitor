use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::windows::ffi::OsStrExt;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetAdaptersAddresses, GetIfTable2, GAA_FLAG_INCLUDE_GATEWAYS,
    IP_ADAPTER_ADDRESSES_LH, MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::{
    IfOperStatusUp, TUNNEL_TYPE_6TO4, TUNNEL_TYPE_IPHTTPS, TUNNEL_TYPE_ISATAP, TUNNEL_TYPE_TEREDO,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W,
    PDH_FMT_DOUBLE, PDH_MORE_DATA,
};
use windows::Win32::System::Power::{CallNtPowerInformation, ProcessorInformation};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::{
    GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetSystemTimes};

pub const HISTORY_LEN: usize = 60;
pub const ADAPTER_AUTO: &str = "";
pub const ADAPTER_ALL: &str = "__all__";

const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const SLEEP_RESUME_DT_THRESHOLD_SECS: f64 = 10.0;
const AUTO_SWITCH_HYSTERESIS_RATIO: f64 = 1.25;
const AUTO_SWITCH_HYSTERESIS_BPS: f64 = 4096.0;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorPowerInformation {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

#[derive(Debug, Clone, Default)]
pub struct AdapterInfo {
    pub id: String,
    pub luid: u64,
    pub if_index: u32,
    pub name: String,
    pub description: String,
    pub is_hardware: bool,
    pub is_up: bool,
    pub has_routable_ip: bool,
    pub has_gateway: bool,
    pub ip_address: String,
    pub gateway: String,
    pub mac: String,
    pub link_speed_mbps: u64,
    pub up_bps: f64,
    pub down_bps: f64,
}

#[derive(Debug, Clone)]
pub struct RawAdapterSample {
    pub luid: u64,
    pub if_index: u32,
    pub name: String,
    pub description: String,
    pub is_hardware: bool,
    pub is_up: bool,
    pub ip_address: String,
    pub gateway: String,
    pub mac: String,
    pub link_speed_mbps: u64,
    pub in_bytes: u64,
    pub out_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct NetworkUpdate {
    pub adapters: Vec<AdapterInfo>,
    pub up_bps: f64,
    pub down_bps: f64,
    pub delta_up_bytes: u64,
    pub delta_down_bytes: u64,
    pub active_adapter_name: String,
    pub active_adapter_desc: String,
    pub active_ip: String,
    pub active_gateway: String,
    pub active_mac: String,
    pub active_link_mbps: u64,
    #[cfg_attr(not(test), allow(dead_code))]
    pub sleep_resumed: bool,
}

#[derive(Debug, Clone)]
pub struct MetricsSnapshot {
    pub up_bps: f64,
    pub down_bps: f64,
    pub session_up_bytes: u64,
    pub session_down_bytes: u64,
    pub active_adapter_name: String,
    pub active_adapter_desc: String,
    pub active_ip: String,
    pub active_gateway: String,
    pub active_mac: String,
    pub active_link_mbps: u64,
    pub cpu_percent: f32,
    pub cpu_freq_ghz: f32,
    pub ram_percent: f32,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub gpu_percent: f32,
    pub gpu_available: bool,
    pub disk_percent: f32,
    pub disk_available: bool,
    pub app_ram_mb: f32,
    pub adapters: Vec<AdapterInfo>,

    pub hist_up: VecDeque<f64>,
    pub hist_down: VecDeque<f64>,
    pub hist_cpu: VecDeque<f32>,
    pub hist_ram: VecDeque<f32>,
    pub hist_gpu: VecDeque<f32>,
    pub hist_disk: VecDeque<f32>,
}

impl Default for MetricsSnapshot {
    fn default() -> Self {
        Self {
            up_bps: 0.0,
            down_bps: 0.0,
            session_up_bytes: 0,
            session_down_bytes: 0,
            active_adapter_name: "Auto".to_string(),
            active_adapter_desc: "Detecting...".to_string(),
            active_ip: "-".to_string(),
            active_gateway: "-".to_string(),
            active_mac: "-".to_string(),
            active_link_mbps: 0,
            cpu_percent: 0.0,
            cpu_freq_ghz: 0.0,
            ram_percent: 0.0,
            ram_used_gb: 0.0,
            ram_total_gb: 0.0,
            gpu_percent: 0.0,
            gpu_available: false,
            disk_percent: 0.0,
            disk_available: false,
            app_ram_mb: 0.0,
            adapters: Vec::new(),
            hist_up: VecDeque::from(vec![0.0; HISTORY_LEN]),
            hist_down: VecDeque::from(vec![0.0; HISTORY_LEN]),
            hist_cpu: VecDeque::from(vec![0.0; HISTORY_LEN]),
            hist_ram: VecDeque::from(vec![0.0; HISTORY_LEN]),
            hist_gpu: VecDeque::from(vec![0.0; HISTORY_LEN]),
            hist_disk: VecDeque::from(vec![0.0; HISTORY_LEN]),
        }
    }
}

/// Returns true for routable unicast IPv4/IPv6 addresses (rejects unspecified, loopback,
/// multicast, APIPA `169.254.0.0/16`, IPv4 broadcast, and IPv6 link-local `fe80::/10`).
pub fn is_routable_ip(ip: &str) -> bool {
    let Ok(addr) = ip.trim().parse::<IpAddr>() else {
        return false;
    };
    match addr {
        IpAddr::V4(v4) => {
            !v4.is_unspecified()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_multicast()
                && !v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            let link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            !v6.is_unspecified() && !v6.is_loopback() && !link_local && !v6.is_multicast()
        }
    }
}

/// Returns true for valid default gateway addresses. Unlike unicast IPs, IPv6 default gateways
/// are normally link-local (`fe80::...`), so only unspecified/loopback/multicast are rejected.
pub fn is_valid_gateway(ip: &str) -> bool {
    let Ok(addr) = ip.trim().parse::<IpAddr>() else {
        return false;
    };
    match addr {
        IpAddr::V4(v4) => !v4.is_unspecified() && !v4.is_loopback() && !v4.is_multicast(),
        IpAddr::V6(v6) => !v6.is_unspecified() && !v6.is_loopback() && !v6.is_multicast(),
    }
}

/// Filters out loopback, NDIS filter/capture miniports, and Windows pseudo-tunnels
/// (Teredo/ISATAP/6to4/IP-HTTPS), while keeping real VPN tunnels (WireGuard/Wintun,
/// OpenVPN TUN/TAP, Tailscale, IKEv2, SSTP, L2TP, PPTP, PPPoE, etc.).
pub fn should_include_adapter(
    if_type: u32,
    tunnel_type: i32,
    description: &str,
    name: &str,
) -> bool {
    if if_type == IF_TYPE_SOFTWARE_LOOPBACK {
        return false;
    }
    if matches!(
        tunnel_type,
        t if t == TUNNEL_TYPE_6TO4.0
            || t == TUNNEL_TYPE_ISATAP.0
            || t == TUNNEL_TYPE_TEREDO.0
            || t == TUNNEL_TYPE_IPHTTPS.0
    ) {
        return false;
    }
    let desc_l = description.trim().to_ascii_lowercase();
    let name_l = name.trim().to_ascii_lowercase();
    if desc_l.is_empty() && name_l.is_empty() {
        return false;
    }
    for bad in [
        "lightweight filter",
        "qos packet scheduler",
        "wfp ",
        "native wifi filter",
        "virtual switch",
        "npcap",
        "teredo",
        "isatap",
        "6to4",
        "ip-https",
        "iphttps",
        "microsoft kernel debug network adapter",
        "wan miniport (ip)",
        "wan miniport (ipv6)",
        "wan miniport (network monitor)",
    ] {
        if desc_l.contains(bad) || name_l.contains(bad) {
            return false;
        }
    }
    true
}

/// Detects whether any adapter appeared, disappeared, or flipped operational state (`is_up`).
pub fn is_topology_changed(prev: &[(u64, bool)], curr: &[RawAdapterSample]) -> bool {
    if prev.len() != curr.len() {
        return true;
    }
    // Order-independent comparison for small adapter lists.
    for s in curr {
        if !prev.iter().any(|&(luid, up)| luid == s.luid && up == s.is_up) {
            return true;
        }
    }
    false
}

fn adapter_tier(a: &AdapterInfo) -> u8 {
    ((a.is_up as u8) << 3)
        | ((a.has_gateway as u8) << 2)
        | ((a.has_routable_ip as u8) << 1)
        | (a.is_hardware as u8)
}

fn adapter_traffic(a: &AdapterInfo) -> f64 {
    a.down_bps + a.up_bps
}

#[derive(Debug, Default)]
pub struct NetworkTracker {
    prev_counters: HashMap<u64, (u64, u64)>, // luid -> (in_bytes, out_bytes)
    last_auto_luid: Option<u64>,
    last_topology: Vec<(u64, bool)>,
}

impl NetworkTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn topology(&self) -> &[(u64, bool)] {
        &self.last_topology
    }

    pub fn seed(&mut self, raw: &[RawAdapterSample]) {
        self.prev_counters.clear();
        self.last_topology.clear();
        for s in raw {
            self.prev_counters.insert(s.luid, (s.in_bytes, s.out_bytes));
            self.last_topology.push((s.luid, s.is_up));
        }
    }

    pub fn update(
        &mut self,
        raw: &[RawAdapterSample],
        dt_secs: f64,
        selected_adapter_id: &str,
    ) -> NetworkUpdate {
        let sleep_resumed = dt_secs > SLEEP_RESUME_DT_THRESHOLD_SECS;
        let dt = dt_secs.max(0.1);

        let mut next_counters: HashMap<u64, (u64, u64)> = HashMap::with_capacity(raw.len());
        let mut next_topology: Vec<(u64, bool)> = Vec::with_capacity(raw.len());
        let mut adapters: Vec<AdapterInfo> = Vec::with_capacity(raw.len());
        let mut deltas: HashMap<u64, (u64, u64)> = HashMap::with_capacity(raw.len());

        for s in raw {
            let (d_out, d_in) = if sleep_resumed {
                (0, 0)
            } else if let Some(&(prev_in, prev_out)) = self.prev_counters.get(&s.luid) {
                if s.in_bytes < prev_in || s.out_bytes < prev_out {
                    // Counter reset (reconnect/driver reload): reseed without bogus spike.
                    (0, 0)
                } else {
                    (s.out_bytes - prev_out, s.in_bytes - prev_in)
                }
            } else {
                // First-seen adapter (e.g. freshly connected VPN or USB tether): seed only.
                (0, 0)
            };

            next_counters.insert(s.luid, (s.in_bytes, s.out_bytes));
            next_topology.push((s.luid, s.is_up));
            deltas.insert(s.luid, (d_out, d_in));

            let up_bps = if sleep_resumed { 0.0 } else { d_out as f64 / dt };
            let down_bps = if sleep_resumed { 0.0 } else { d_in as f64 / dt };

            adapters.push(AdapterInfo {
                id: s.luid.to_string(),
                luid: s.luid,
                if_index: s.if_index,
                name: s.name.clone(),
                description: s.description.clone(),
                is_hardware: s.is_hardware,
                is_up: s.is_up,
                has_routable_ip: is_routable_ip(&s.ip_address),
                has_gateway: is_valid_gateway(&s.gateway),
                ip_address: s.ip_address.clone(),
                gateway: s.gateway.clone(),
                mac: s.mac.clone(),
                link_speed_mbps: s.link_speed_mbps,
                up_bps,
                down_bps,
            });
        }

        // Automatically prunes disappeared ephemeral VPN/USB adapters.
        self.prev_counters = next_counters;
        self.last_topology = next_topology;

        // Sort: UP -> Gateway -> Routable IP -> Physical NIC -> Name
        adapters.sort_by(|a, b| {
            adapter_tier(b)
                .cmp(&adapter_tier(a))
                .then_with(|| a.name.cmp(&b.name))
        });

        let selected_auto_idx = self.pick_auto_index(&adapters);

        if selected_adapter_id == ADAPTER_ALL {
            return self.build_all_active_update(adapters, &deltas, sleep_resumed);
        }

        let pinned_idx = if selected_adapter_id != ADAPTER_AUTO {
            adapters.iter().position(|a| {
                a.id == selected_adapter_id || a.if_index.to_string() == selected_adapter_id
            })
        } else {
            None
        };

        let chosen_idx = pinned_idx.or(selected_auto_idx);
        if let Some(idx) = chosen_idx {
            let a = &adapters[idx];
            if pinned_idx.is_none() {
                self.last_auto_luid = Some(a.luid);
            }
            let (du, dd) = deltas.get(&a.luid).copied().unwrap_or((0, 0));
            let active_adapter_name = a.name.clone();
            let active_adapter_desc = a.description.clone();
            let active_ip = if a.ip_address.is_empty() {
                "-".into()
            } else {
                a.ip_address.clone()
            };
            let active_gateway = if a.gateway.is_empty() {
                "-".into()
            } else {
                a.gateway.clone()
            };
            let active_mac = if a.mac.is_empty() {
                "-".into()
            } else {
                a.mac.clone()
            };
            let active_link_mbps = a.link_speed_mbps;
            let up_bps = a.up_bps;
            let down_bps = a.down_bps;
            NetworkUpdate {
                adapters,
                up_bps,
                down_bps,
                delta_up_bytes: du,
                delta_down_bytes: dd,
                active_adapter_name,
                active_adapter_desc,
                active_ip,
                active_gateway,
                active_mac,
                active_link_mbps,
                sleep_resumed,
            }
        } else {
            self.last_auto_luid = None;
            NetworkUpdate {
                adapters,
                up_bps: 0.0,
                down_bps: 0.0,
                delta_up_bytes: 0,
                delta_down_bytes: 0,
                active_adapter_name: "Disconnected".into(),
                active_adapter_desc: "No active adapter".into(),
                active_ip: "-".into(),
                active_gateway: "-".into(),
                active_mac: "-".into(),
                active_link_mbps: 0,
                sleep_resumed,
            }
        }
    }

    fn pick_auto_index(&self, adapters: &[AdapterInfo]) -> Option<usize> {
        if adapters.is_empty() {
            return None;
        }
        let mut best_idx = 0usize;
        let mut best_tier = adapter_tier(&adapters[0]);
        let mut best_traffic = adapter_traffic(&adapters[0]);

        for (i, a) in adapters.iter().enumerate().skip(1) {
            let tier = adapter_tier(a);
            let traffic = adapter_traffic(a);
            if tier > best_tier || (tier == best_tier && traffic > best_traffic) {
                best_idx = i;
                best_tier = tier;
                best_traffic = traffic;
            }
        }

        // Hysteresis: if previous auto adapter is still in the top tier, avoid flapping on noise.
        if let Some(prev_luid) = self.last_auto_luid {
            if let Some(prev_idx) = adapters.iter().position(|a| a.luid == prev_luid) {
                if prev_idx != best_idx && adapter_tier(&adapters[prev_idx]) == best_tier {
                    let prev_traffic = adapter_traffic(&adapters[prev_idx]);
                    if best_traffic <= prev_traffic * AUTO_SWITCH_HYSTERESIS_RATIO + AUTO_SWITCH_HYSTERESIS_BPS
                    {
                        return Some(prev_idx);
                    }
                }
            }
        }

        Some(best_idx)
    }

    fn build_all_active_update(
        &mut self,
        adapters: Vec<AdapterInfo>,
        deltas: &HashMap<u64, (u64, u64)>,
        sleep_resumed: bool,
    ) -> NetworkUpdate {
        let is_eligible = |a: &AdapterInfo| {
            a.is_up && (a.has_routable_ip || a.has_gateway || adapter_traffic(a) > 0.0)
        };

        // Sum only UP physical NICs when any exist so encrypted VPN tunnel traffic
        // is never double-counted on top of its underlying Wi-Fi/Ethernet adapter.
        let mut included: Vec<&AdapterInfo> = adapters
            .iter()
            .filter(|a| a.is_hardware && is_eligible(a))
            .collect();
        if included.is_empty() {
            included = adapters
                .iter()
                .filter(|a| !a.is_hardware && is_eligible(a))
                .collect();
        }

        if included.is_empty() {
            return NetworkUpdate {
                adapters,
                up_bps: 0.0,
                down_bps: 0.0,
                delta_up_bytes: 0,
                delta_down_bytes: 0,
                active_adapter_name: "All Active".into(),
                active_adapter_desc: "No active adapter".into(),
                active_ip: "-".into(),
                active_gateway: "-".into(),
                active_mac: "-".into(),
                active_link_mbps: 0,
                sleep_resumed,
            };
        }

        let mut up_bps = 0.0;
        let mut down_bps = 0.0;
        let mut delta_up = 0u64;
        let mut delta_down = 0u64;
        let mut total_link = 0u64;
        let mut names = Vec::with_capacity(included.len());

        for a in &included {
            up_bps += a.up_bps;
            down_bps += a.down_bps;
            let (du, dd) = deltas.get(&a.luid).copied().unwrap_or((0, 0));
            delta_up = delta_up.saturating_add(du);
            delta_down = delta_down.saturating_add(dd);
            total_link = total_link.saturating_add(a.link_speed_mbps);
            names.push(a.name.as_str());
        }

        let (active_adapter_name, active_adapter_desc, active_ip, active_gateway, active_mac) =
            if included.len() == 1 {
                let a = included[0];
                (
                    format!("All Active (1)"),
                    a.name.clone(),
                    if a.ip_address.is_empty() { "-".into() } else { a.ip_address.clone() },
                    if a.gateway.is_empty() { "-".into() } else { a.gateway.clone() },
                    if a.mac.is_empty() { "-".into() } else { a.mac.clone() },
                )
            } else {
                (
                    format!("All Active ({})", included.len()),
                    names.join(" + "),
                    "Multiple".into(),
                    "Multiple".into(),
                    "Multiple".into(),
                )
            };

        NetworkUpdate {
            adapters,
            up_bps,
            down_bps,
            delta_up_bytes: delta_up,
            delta_down_bytes: delta_down,
            active_adapter_name,
            active_adapter_desc,
            active_ip,
            active_gateway,
            active_mac,
            active_link_mbps: total_link,
            sleep_resumed,
        }
    }
}

struct PdhSingleCounter {
    query: isize,
    counter: isize,
    ok: bool,
}

impl PdhSingleCounter {
    fn new(path: &str) -> Self {
        unsafe {
            let mut query: isize = 0;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != ERROR_SUCCESS.0 {
                return Self { query: 0, counter: 0, ok: false };
            }
            let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(std::iter::once(0)).collect();
            let mut counter: isize = 0;
            if PdhAddEnglishCounterW(query, PCWSTR(wide.as_ptr()), 0, &mut counter) != ERROR_SUCCESS.0 {
                let _ = PdhCloseQuery(query);
                return Self { query: 0, counter: 0, ok: false };
            }
            let _ = PdhCollectQueryData(query);
            Self { query, counter, ok: true }
        }
    }

    fn collect_and_read(&self) -> Option<f64> {
        if !self.ok {
            return None;
        }
        unsafe {
            if PdhCollectQueryData(self.query) != ERROR_SUCCESS.0 {
                return None;
            }
            let mut val = PDH_FMT_COUNTERVALUE::default();
            let mut ctype = 0u32;
            if PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, Some(&mut ctype), &mut val)
                != ERROR_SUCCESS.0
            {
                return None;
            }
            let d = val.Anonymous.doubleValue;
            if d.is_finite() { Some(d) } else { None }
        }
    }

    fn collect_and_read_gpu_max(&self) -> Option<f32> {
        if !self.ok {
            return None;
        }
        unsafe {
            if PdhCollectQueryData(self.query) != ERROR_SUCCESS.0 {
                return None;
            }
            let mut buf_size = 0u32;
            let mut item_count = 0u32;
            let st = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                None,
            );
            if st != PDH_MORE_DATA || buf_size == 0 {
                return None;
            }
            let elem_count = (buf_size as usize + std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>() - 1)
                / std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let mut buffer: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = vec![std::mem::zeroed(); elem_count];
            let st2 = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                Some(buffer.as_mut_ptr()),
            );
            if st2 != ERROR_SUCCESS.0 {
                return None;
            }
            let mut by_engine: HashMap<String, f64> = HashMap::new();
            for item in buffer.iter().take(item_count as usize) {
                if item.szName.0.is_null() {
                    continue;
                }
                let name = utf16_ptr_to_string(item.szName.0);
                let eng = gpu_engine_group_key(&name);
                let v = item.FmtValue.Anonymous.doubleValue;
                if v.is_finite() && v > 0.0 {
                    *by_engine.entry(eng).or_insert(0.0) += v;
                }
            }
            let max_v = by_engine.values().copied().fold(0.0f64, f64::max);
            Some(max_v.clamp(0.0, 100.0) as f32)
        }
    }
}

impl Drop for PdhSingleCounter {
    fn drop(&mut self) {
        if self.ok {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }
}

fn utf16_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

fn utf16_array_to_string(arr: &[u16]) -> String {
    let len = arr.iter().position(|&c| c == 0).unwrap_or(arr.len());
    String::from_utf16_lossy(&arr[..len])
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

unsafe fn format_sockaddr_ip(sa: *const windows::Win32::Networking::WinSock::SOCKADDR) -> Option<(String, bool)> {
    if sa.is_null() {
        return None;
    }
    let fam = (*sa).sa_family;
    if fam == AF_INET {
        let sin = &*(sa as *const SOCKADDR_IN);
        let ip = Ipv4Addr::from(sin.sin_addr.S_un.S_addr.to_ne_bytes()).to_string();
        Some((ip, true))
    } else if fam == AF_INET6 {
        let sin6 = &*(sa as *const SOCKADDR_IN6);
        let ip = Ipv6Addr::from(sin6.sin6_addr.u.Byte).to_string();
        Some((ip, false))
    } else {
        None
    }
}

pub struct SystemMonitor {
    last_time: Instant,
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    tracker: NetworkTracker,
    cached_meta: HashMap<u64, AdapterMeta>,
    meta_refresh_counter: u32,
    max_cpu_ghz: f32,

    pdh_cpu: PdhSingleCounter,
    pdh_cpu_freq: PdhSingleCounter,
    pdh_gpu: PdhSingleCounter,
    pdh_disk: PdhSingleCounter,

    pub snapshot: MetricsSnapshot,
}

#[derive(Clone, Default)]
struct AdapterMeta {
    friendly_name: String,
    ip: String,
    gateway: String,
    mac: String,
}

impl SystemMonitor {
    pub fn new() -> Self {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        unsafe {
            let _ = GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user));
        }

        let max_cpu_ghz = query_max_cpu_ghz();
        let mut mon = Self {
            last_time: Instant::now(),
            prev_idle: filetime_to_u64(idle),
            prev_kernel: filetime_to_u64(kernel),
            prev_user: filetime_to_u64(user),
            tracker: NetworkTracker::new(),
            cached_meta: HashMap::new(),
            meta_refresh_counter: 0,
            max_cpu_ghz,
            pdh_cpu: PdhSingleCounter::new("\\Processor Information(_Total)\\% Processor Utility"),
            pdh_cpu_freq: PdhSingleCounter::new("\\Processor Information(_Total)\\% Processor Performance"),
            pdh_gpu: PdhSingleCounter::new("\\GPU Engine(*)\\Utilization Percentage"),
            pdh_disk: PdhSingleCounter::new("\\PhysicalDisk(_Total)\\% Idle Time"),
            snapshot: MetricsSnapshot::default(),
        };
        mon.refresh_adapter_meta();
        let raw = mon.query_if_table2();
        mon.tracker.seed(&raw);
        mon
    }

    pub fn refresh_adapter_meta(&mut self) {
        let mut map = HashMap::new();
        unsafe {
            let mut size = 16384u32;
            let mut buf = vec![0u64; (size as usize + 7) / 8];
            let flags = GAA_FLAG_INCLUDE_GATEWAYS;
            let mut ret = 111u32;
            for _ in 0..3 {
                ret = GetAdaptersAddresses(
                    AF_UNSPEC.0 as u32,
                    flags,
                    None,
                    Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                    &mut size,
                );
                if ret != 111 /* ERROR_BUFFER_OVERFLOW */ {
                    break;
                }
                buf.resize((size as usize + 7) / 8, 0);
            }
            if ret == 0 {
                let mut curr = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
                while !curr.is_null() {
                    let item = &*curr;
                    let desc = utf16_ptr_to_string(item.Description.0);
                    let friendly = utf16_ptr_to_string(item.FriendlyName.0);

                    // Walk all unicast addresses; prefer routable IPv4 > routable IPv6 > other IPv4 > other IPv6.
                    let mut best_ip = String::new();
                    let mut best_rank = 0u8;
                    let mut ua = item.FirstUnicastAddress;
                    while !ua.is_null() {
                        if let Some((ip, is_v4)) = format_sockaddr_ip((*ua).Address.lpSockaddr) {
                            let routable = is_routable_ip(&ip);
                            let rank = match (routable, is_v4) {
                                (true, true) => 4,
                                (true, false) => 3,
                                (false, true) => 2,
                                (false, false) => 1,
                            };
                            if rank > best_rank {
                                best_rank = rank;
                                best_ip = ip;
                                if rank == 4 {
                                    break;
                                }
                            }
                        }
                        ua = (*ua).Next;
                    }

                    // Walk all gateway addresses; prefer valid IPv4 > valid IPv6 (including fe80::).
                    let mut best_gw = String::new();
                    let mut best_gw_rank = 0u8;
                    let mut gw = item.FirstGatewayAddress;
                    while !gw.is_null() {
                        if let Some((ip, is_v4)) = format_sockaddr_ip((*gw).Address.lpSockaddr) {
                            if is_valid_gateway(&ip) {
                                let rank = if is_v4 { 2 } else { 1 };
                                if rank > best_gw_rank {
                                    best_gw_rank = rank;
                                    best_gw = ip;
                                    if rank == 2 {
                                        break;
                                    }
                                }
                            }
                        }
                        gw = (*gw).Next;
                    }

                    let mac = if item.PhysicalAddressLength > 0 {
                        let len = (item.PhysicalAddressLength as usize).min(8);
                        item.PhysicalAddress[..len]
                            .iter()
                            .map(|b| format!("{:02X}", b))
                            .collect::<Vec<_>>()
                            .join(":")
                    } else {
                        String::new()
                    };

                    let luid = item.Luid.Value;
                    map.insert(
                        luid,
                        AdapterMeta {
                            friendly_name: if friendly.is_empty() { desc.clone() } else { friendly },
                            ip: best_ip,
                            gateway: best_gw,
                            mac,
                        },
                    );
                    curr = item.Next;
                }
            }
        }
        self.cached_meta = map;
    }

    fn query_if_table2(&self) -> Vec<RawAdapterSample> {
        let mut out = Vec::new();
        unsafe {
            let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
            if GetIfTable2(&mut table).is_err() || table.is_null() {
                return out;
            }
            let num = (*table).NumEntries as usize;
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), num);
            for row in rows {
                let desc = utf16_array_to_string(&row.Description);
                let luid = row.InterfaceLuid.Value;
                let meta = self.cached_meta.get(&luid);
                let name = meta
                    .map(|m| m.friendly_name.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        let alias = utf16_array_to_string(&row.Alias);
                        if alias.is_empty() { desc.clone() } else { alias }
                    });

                if !should_include_adapter(row.Type, row.TunnelType.0, &desc, &name) {
                    continue;
                }

                let is_hardware = (row.InterfaceAndOperStatusFlags._bitfield & 1) != 0;
                let is_up = row.OperStatus == IfOperStatusUp;
                let link_speed_mbps = if row.ReceiveLinkSpeed == u64::MAX {
                    0
                } else {
                    row.ReceiveLinkSpeed / 1_000_000
                };

                out.push(RawAdapterSample {
                    luid,
                    if_index: row.InterfaceIndex,
                    name,
                    description: desc,
                    is_hardware,
                    is_up,
                    ip_address: meta.map(|m| m.ip.clone()).unwrap_or_default(),
                    gateway: meta.map(|m| m.gateway.clone()).unwrap_or_default(),
                    mac: meta.map(|m| m.mac.clone()).unwrap_or_default(),
                    link_speed_mbps,
                    in_bytes: row.InOctets,
                    out_bytes: row.OutOctets,
                });
            }
            let _ = FreeMibTable(table as *const _);
        }
        out
    }

    /// Updates all metrics and returns `(delta_up_bytes, delta_down_bytes)` for traffic history.
    pub fn sample(&mut self, selected_adapter_id: &str, poll_gpu: bool) -> (u64, u64) {
        let now = Instant::now();
        let dt_raw = now.duration_since(self.last_time).as_secs_f64();
        self.last_time = now;

        let mut raw = self.query_if_table2();
        let topo_changed = is_topology_changed(self.tracker.topology(), &raw);
        let any_up_missing_ip = raw.iter().any(|a| a.is_up && !is_routable_ip(&a.ip_address));

        self.meta_refresh_counter += 1;
        if topo_changed
            || dt_raw > SLEEP_RESUME_DT_THRESHOLD_SECS
            || (any_up_missing_ip && self.meta_refresh_counter >= 2)
            || self.meta_refresh_counter >= 30
        {
            self.meta_refresh_counter = 0;
            self.refresh_adapter_meta();
            // Re-apply freshly fetched metadata right away (zero-tick lag on network switch/VPN).
            for a in &mut raw {
                if let Some(m) = self.cached_meta.get(&a.luid) {
                    if !m.friendly_name.is_empty() {
                        a.name = m.friendly_name.clone();
                    }
                    a.ip_address = m.ip.clone();
                    a.gateway = m.gateway.clone();
                    a.mac = m.mac.clone();
                }
            }
        }

        let net = self.tracker.update(&raw, dt_raw, selected_adapter_id);
        self.snapshot.up_bps = net.up_bps;
        self.snapshot.down_bps = net.down_bps;
        self.snapshot.session_up_bytes = self.snapshot.session_up_bytes.saturating_add(net.delta_up_bytes);
        self.snapshot.session_down_bytes = self.snapshot.session_down_bytes.saturating_add(net.delta_down_bytes);
        self.snapshot.active_adapter_name = net.active_adapter_name;
        self.snapshot.active_adapter_desc = net.active_adapter_desc;
        self.snapshot.active_ip = net.active_ip;
        self.snapshot.active_gateway = net.active_gateway;
        self.snapshot.active_mac = net.active_mac;
        self.snapshot.active_link_mbps = net.active_link_mbps;
        self.snapshot.adapters = net.adapters;

        // CPU usage (PDH Utility matches Task Manager; fallback to GetSystemTimes)
        let cpu = self
            .pdh_cpu
            .collect_and_read()
            .map(|v| v.clamp(0.0, 100.0) as f32)
            .unwrap_or_else(|| self.sample_cpu_system_times());
        // Still advance GetSystemTimes baseline so fallback stays fresh
        if self.pdh_cpu.ok {
            let _ = self.sample_cpu_system_times();
        }
        self.snapshot.cpu_percent = cpu;

        // CPU frequency
        if let Some(perf_pct) = self.pdh_cpu_freq.collect_and_read() {
            if self.max_cpu_ghz > 0.0 {
                self.snapshot.cpu_freq_ghz = ((perf_pct / 100.0) as f32) * self.max_cpu_ghz;
            }
        } else {
            self.snapshot.cpu_freq_ghz = self.max_cpu_ghz;
        }

        // RAM usage
        unsafe {
            let mut mem = MEMORYSTATUSEX {
                dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            if GlobalMemoryStatusEx(&mut mem).is_ok() {
                let total = mem.ullTotalPhys as f64;
                let avail = mem.ullAvailPhys as f64;
                let used = (total - avail).max(0.0);
                self.snapshot.ram_percent = mem.dwMemoryLoad as f32;
                self.snapshot.ram_total_gb = (total / (1024.0 * 1024.0 * 1024.0)) as f32;
                self.snapshot.ram_used_gb = (used / (1024.0 * 1024.0 * 1024.0)) as f32;
            }
        }

        // GPU usage (only poll wildcard \GPU Engine(*) when GPU is visible)
        if poll_gpu {
            if let Some(g) = self.pdh_gpu.collect_and_read_gpu_max() {
                self.snapshot.gpu_percent = g;
                self.snapshot.gpu_available = true;
            }
        }

        // Disk usage (100 - idle; NVMe multi-queue idle can exceed 100%)
        if let Some(idle) = self.pdh_disk.collect_and_read() {
            let clamped = idle.clamp(0.0, 100.0);
            self.snapshot.disk_percent = (100.0 - clamped) as f32;
            self.snapshot.disk_available = true;
        }

        // App's own working set RAM (to showcase the tiny footprint!)
        unsafe {
            let mut pmc = PROCESS_MEMORY_COUNTERS {
                cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                ..Default::default()
            };
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).is_ok() {
                self.snapshot.app_ram_mb = pmc.WorkingSetSize as f32 / (1024.0 * 1024.0);
            }
        }

        // Push to ring buffers
        push_ring(&mut self.snapshot.hist_up, net.up_bps);
        push_ring(&mut self.snapshot.hist_down, net.down_bps);
        push_ring(&mut self.snapshot.hist_cpu, cpu);
        push_ring(&mut self.snapshot.hist_ram, self.snapshot.ram_percent);
        push_ring(&mut self.snapshot.hist_gpu, self.snapshot.gpu_percent);
        push_ring(&mut self.snapshot.hist_disk, self.snapshot.disk_percent);

        (net.delta_up_bytes, net.delta_down_bytes)
    }

    fn sample_cpu_system_times(&mut self) -> f32 {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        unsafe {
            let _ = GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user));
        }
        let i = filetime_to_u64(idle);
        let k = filetime_to_u64(kernel);
        let u = filetime_to_u64(user);
        let di = i.saturating_sub(self.prev_idle);
        let dk = k.saturating_sub(self.prev_kernel);
        let du = u.saturating_sub(self.prev_user);
        self.prev_idle = i;
        self.prev_kernel = k;
        self.prev_user = u;
        let total = dk.saturating_add(du);
        if total == 0 {
            0.0
        } else {
            (((total.saturating_sub(di)) as f64 * 100.0) / total as f64).clamp(0.0, 100.0) as f32
        }
    }
}

fn gpu_engine_group_key(instance_name: &str) -> String {
    // Format: "pid_1234_luid_0x00000000_0x00012345_phys_0_eng_0_engtype_3D"
    // Group per physical adapter + engine type so dual GPUs aren't summed together.
    let luid_idx = instance_name.find("luid_");
    let eng_type = instance_name.rfind("_engtype_");
    let eng_idx = instance_name.rfind("_eng_");
    match (luid_idx, eng_idx, eng_type) {
        (Some(l), Some(e), Some(t)) if l < e && e < t => {
            format!("{}{}", &instance_name[l..e], &instance_name[t..])
        }
        _ => instance_name.rsplit('_').next().unwrap_or(instance_name).to_string(),
    }
}

fn push_ring<T>(q: &mut VecDeque<T>, val: T) {
    if q.len() >= HISTORY_LEN {
        q.pop_front();
    }
    q.push_back(val);
}

fn query_max_cpu_ghz() -> f32 {
    unsafe {
        let mut si = SYSTEM_INFO::default();
        GetSystemInfo(&mut si);
        let count = si.dwNumberOfProcessors.max(1) as usize;
        let mut info = vec![ProcessorPowerInformation::default(); count];
        let bytes = (info.len() * std::mem::size_of::<ProcessorPowerInformation>()) as u32;
        let status = CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(info.as_mut_ptr() as *mut _),
            bytes,
        );
        if status.is_ok() {
            let max_mhz = info.iter().map(|i| i.max_mhz).max().unwrap_or(0);
            max_mhz as f32 / 1000.0
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_adapter(
        luid: u64,
        if_index: u32,
        name: &str,
        is_hardware: bool,
        is_up: bool,
        ip: &str,
        gw: &str,
        in_b: u64,
        out_b: u64,
    ) -> RawAdapterSample {
        RawAdapterSample {
            luid,
            if_index,
            name: name.to_string(),
            description: format!("Desc {}", name),
            is_hardware,
            is_up,
            ip_address: ip.to_string(),
            gateway: gw.to_string(),
            mac: "AA:BB:CC:DD:EE:FF".to_string(),
            link_speed_mbps: 1000,
            in_bytes: in_b,
            out_bytes: out_b,
        }
    }

    #[test]
    fn ip_and_gateway_validation() {
        assert!(is_routable_ip("192.168.1.42"));
        assert!(is_routable_ip("10.8.0.2"));
        assert!(is_routable_ip("2606:4700:4700::1111"));
        assert!(!is_routable_ip(""));
        assert!(!is_routable_ip("0.0.0.0"));
        assert!(!is_routable_ip("127.0.0.1"));
        assert!(!is_routable_ip("169.254.12.34"));
        assert!(!is_routable_ip("::"));
        assert!(!is_routable_ip("::1"));
        assert!(!is_routable_ip("fe80::1234:5678"));
        assert!(!is_routable_ip("255.255.255.255"));

        assert!(is_valid_gateway("192.168.1.1"));
        assert!(is_valid_gateway("fe80::1")); // IPv6 default router is normally link-local
        assert!(!is_valid_gateway("0.0.0.0"));
        assert!(!is_valid_gateway("::"));
        assert!(!is_valid_gateway("127.0.0.1"));
    }

    #[test]
    fn filter_keeps_real_vpn_and_drops_pseudo_tunnels() {
        // Real VPNs kept
        assert!(should_include_adapter(131, 0, "WireGuard Tunnel", "wg0"));
        assert!(should_include_adapter(53, 0, "Wintun Userspace Tunnel", "Tailscale"));
        assert!(should_include_adapter(23, 0, "WAN Miniport (IKEv2)", "VPN Work"));
        assert!(should_include_adapter(6, 0, "TAP-Windows Adapter V9", "OpenVPN"));
        assert!(should_include_adapter(131, 1, "Cisco AnyConnect Secure Mobility", "Ethernet 2"));

        // Loopback, filters, and Windows pseudo-tunnels dropped
        assert!(!should_include_adapter(24, 0, "Software Loopback Interface 1", "Loopback"));
        assert!(!should_include_adapter(131, TUNNEL_TYPE_TEREDO.0, "Microsoft Teredo Tunneling", "Teredo"));
        assert!(!should_include_adapter(131, TUNNEL_TYPE_ISATAP.0, "Microsoft ISATAP Adapter", "ISATAP"));
        assert!(!should_include_adapter(131, TUNNEL_TYPE_6TO4.0, "Microsoft 6to4 Adapter", "6to4"));
        assert!(!should_include_adapter(131, TUNNEL_TYPE_IPHTTPS.0, "IP-HTTPS Platform", "IPHTTPS"));
        assert!(!should_include_adapter(6, 0, "Realtek-WFP Native MAC Layer LightWeight Filter", "Wi-Fi"));
        assert!(!should_include_adapter(6, 0, "Npcap Packet Driver", "Npcap"));
        assert!(!should_include_adapter(131, 0, "WAN Miniport (IP)", "WAN Miniport (IP)"));
        assert!(!should_include_adapter(131, 0, "WAN Miniport (IPv6)", "WAN Miniport (IPv6)"));
    }

    #[test]
    fn vpn_connect_disconnect_no_double_count_in_all_active_and_no_first_seen_spike() {
        let mut tracker = NetworkTracker::new();
        let wifi0 = make_adapter(100, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 1000, 500);
        tracker.seed(&[wifi0]);

        // Tick 1: VPN appears with large pre-existing OS byte counters -> must NOT spike!
        let wifi1 = make_adapter(100, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 11_000, 2_500);
        let vpn1 = make_adapter(200, 20, "WireGuard", false, true, "10.8.0.2", "10.8.0.1", 9_000_000, 4_000_000);
        let u1 = tracker.update(&[wifi1, vpn1], 1.0, ADAPTER_ALL);
        assert_eq!(u1.delta_down_bytes, 10_000);
        assert_eq!(u1.delta_up_bytes, 2_000);
        assert_eq!(u1.active_adapter_name, "All Active (1)");

        // Tick 2: Both carry encapsulated traffic (Wi-Fi slightly higher due to WG overhead).
        // All Active MUST count physical Wi-Fi only (no 2x double-count)!
        let wifi2 = make_adapter(100, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 116_000, 52_500);
        let vpn2 = make_adapter(200, 20, "WireGuard", false, true, "10.8.0.2", "10.8.0.1", 9_100_000, 4_048_000);
        let u2 = tracker.update(&[wifi2, vpn2], 1.0, ADAPTER_ALL);
        assert_eq!(u2.delta_down_bytes, 105_000);
        assert_eq!(u2.delta_up_bytes, 50_000);

        // User explicitly pins VPN tunnel -> gets exact unencapsulated tunnel speed.
        let wifi3 = make_adapter(100, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 221_000, 102_500);
        let vpn3 = make_adapter(200, 20, "WireGuard", false, true, "10.8.0.2", "10.8.0.1", 9_200_000, 4_096_000);
        let u3 = tracker.update(&[wifi3, vpn3], 1.0, "200");
        assert_eq!(u3.active_adapter_name, "WireGuard");
        assert_eq!(u3.delta_down_bytes, 100_000);
        assert_eq!(u3.delta_up_bytes, 48_000);

        // VPN disconnects: pinned ID gracefully falls back to Auto (Wi-Fi) and VPN LUID is pruned.
        let wifi4 = make_adapter(100, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 231_000, 107_500);
        let u4 = tracker.update(&[wifi4], 1.0, "200");
        assert_eq!(u4.active_adapter_name, "Wi-Fi");
        assert_eq!(u4.delta_down_bytes, 10_000);
        assert!(!tracker.prev_counters.contains_key(&200));

        // VPN reconnects with same LUID starting at counter 0 -> no spike, cleanly re-attaches!
        let wifi5 = make_adapter(100, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 241_000, 112_500);
        let vpn5 = make_adapter(200, 20, "WireGuard", false, true, "10.8.0.2", "10.8.0.1", 500, 200);
        let u5 = tracker.update(&[wifi5, vpn5], 1.0, "200");
        assert_eq!(u5.active_adapter_name, "WireGuard");
        assert_eq!(u5.delta_down_bytes, 0);
        assert_eq!(u5.delta_up_bytes, 0);
    }

    #[test]
    fn wifi_to_ethernet_switch_and_topology_change_detection() {
        let mut tracker = NetworkTracker::new();
        let wifi = make_adapter(1, 11, "Wi-Fi", true, true, "192.168.1.10", "192.168.1.1", 1000, 1000);
        let eth_down = make_adapter(2, 12, "Ethernet", true, false, "", "", 0, 0);
        tracker.seed(&[wifi, eth_down]);

        // Ethernet cable plugged in -> topology change immediately detected.
        let wifi_b = make_adapter(1, 11, "Wi-Fi", true, true, "192.168.1.10", "192.168.1.1", 2000, 1500);
        let eth_up = make_adapter(2, 12, "Ethernet", true, true, "192.168.1.20", "192.168.1.1", 5000, 3000);
        assert!(is_topology_changed(tracker.topology(), &[wifi_b.clone(), eth_up.clone()]));

        // Both physical UP with gateway; Ethernet receives heavy download -> Auto switches cleanly.
        let u1 = tracker.update(&[wifi_b, eth_up], 1.0, ADAPTER_AUTO);
        assert_eq!(u1.active_adapter_name, "Ethernet");
        assert_eq!(u1.delta_down_bytes, 5000);

        // Next tick: Wi-Fi disconnects, Ethernet stays UP and active.
        let wifi_off = make_adapter(1, 11, "Wi-Fi", true, false, "", "", 2000, 1500);
        let eth_up2 = make_adapter(2, 12, "Ethernet", true, true, "192.168.1.20", "192.168.1.1", 105_000, 23_000);
        assert!(is_topology_changed(tracker.topology(), &[wifi_off.clone(), eth_up2.clone()]));
        let u2 = tracker.update(&[wifi_off, eth_up2], 1.0, ADAPTER_AUTO);
        assert_eq!(u2.active_adapter_name, "Ethernet");
        assert_eq!(u2.delta_down_bytes, 100_000);
        assert_eq!(u2.delta_up_bytes, 20_000);
    }

    #[test]
    fn disconnect_reconnect_and_counter_reset_zeroes_delta() {
        let mut tracker = NetworkTracker::new();
        let nic = make_adapter(50, 5, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 500_000, 200_000);
        tracker.seed(&[nic]);

        // Driver reset drops OS counters below previous baseline.
        let nic_reset = make_adapter(50, 5, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 1024, 512);
        let u1 = tracker.update(&[nic_reset], 1.0, ADAPTER_AUTO);
        assert_eq!(u1.delta_down_bytes, 0);
        assert_eq!(u1.delta_up_bytes, 0);

        // Next normal tick computes cleanly from new baseline.
        let nic_next = make_adapter(50, 5, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 5120, 1536);
        let u2 = tracker.update(&[nic_next], 1.0, ADAPTER_AUTO);
        assert_eq!(u2.delta_down_bytes, 4096);
        assert_eq!(u2.delta_up_bytes, 1024);
    }

    #[test]
    fn sleep_resume_reseeds_without_spike() {
        let mut tracker = NetworkTracker::new();
        tracker.seed(&[make_adapter(1, 1, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 1_000, 1_000)]);

        // Machine wakes after 1 hour (`dt = 3600s`) with huge byte accumulation.
        let wake = make_adapter(1, 1, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 500_000_000, 100_000_000);
        let u = tracker.update(&[wake], 3600.0, ADAPTER_AUTO);
        assert!(u.sleep_resumed);
        assert_eq!(u.delta_down_bytes, 0);
        assert_eq!(u.delta_up_bytes, 0);
        assert_eq!(u.down_bps, 0.0);
        assert_eq!(u.up_bps, 0.0);

        // Next 1s tick reports exact fresh delta.
        let after = make_adapter(1, 1, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 500_010_000, 100_005_000);
        let u2 = tracker.update(&[after], 1.0, ADAPTER_AUTO);
        assert!(!u2.sleep_resumed);
        assert_eq!(u2.delta_down_bytes, 10_000);
        assert_eq!(u2.delta_up_bytes, 5_000);
    }

    #[test]
    fn ipv6_only_beats_apipa_and_wsl_loses_to_idle_wifi() {
        let mut tracker = NetworkTracker::new();
        let wsl = make_adapter(1, 1, "vEthernet (WSL)", false, true, "172.24.0.1", "", 0, 0);
        let apipa = make_adapter(2, 2, "USB Dock", true, true, "169.254.10.20", "", 0, 0);
        let ipv6_wifi = make_adapter(3, 3, "Wi-Fi IPv6", true, true, "2001:db8::42", "fe80::1", 0, 0);
        tracker.seed(&[wsl.clone(), apipa.clone(), ipv6_wifi.clone()]);

        let wsl_busy = make_adapter(1, 1, "vEthernet (WSL)", false, true, "172.24.0.1", "", 50_000, 50_000);
        let apipa_busy = make_adapter(2, 2, "USB Dock", true, true, "169.254.10.20", "", 50_000, 50_000);
        let u = tracker.update(&[wsl_busy, apipa_busy, ipv6_wifi], 1.0, ADAPTER_AUTO);
        // Idle Wi-Fi with real IPv6 + fe80:: default gateway beats WSL (no gw) and APIPA (non-routable, no gw).
        assert_eq!(u.active_adapter_name, "Wi-Fi IPv6");
        assert_eq!(u.adapters[0].name, "Wi-Fi IPv6");
        assert!(u.adapters[0].has_routable_ip);
        assert!(u.adapters[0].has_gateway);
        assert!(!u.adapters.iter().find(|a| a.name == "USB Dock").unwrap().has_routable_ip);
    }

    #[test]
    fn auto_hysteresis_prevents_flapping_and_switches_on_real_load() {
        let mut tracker = NetworkTracker::new();
        let wifi = make_adapter(10, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 0, 0);
        let eth = make_adapter(20, 20, "Ethernet", true, true, "192.168.1.6", "192.168.1.1", 0, 0);
        tracker.seed(&[wifi, eth]);

        // Initial pick: Ethernet wins alphabetically among tied idle adapters.
        let u0 = tracker.update(
            &[
                make_adapter(10, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 1000, 0),
                make_adapter(20, 20, "Ethernet", true, true, "192.168.1.6", "192.168.1.1", 1000, 0),
            ],
            1.0,
            ADAPTER_AUTO,
        );
        assert_eq!(u0.active_adapter_name, "Ethernet");

        // Tiny background noise on Wi-Fi (2 KB/s vs 1 KB/s) stays sticky on Ethernet.
        let u1 = tracker.update(
            &[
                make_adapter(10, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 3000, 0),
                make_adapter(20, 20, "Ethernet", true, true, "192.168.1.6", "192.168.1.1", 2000, 0),
            ],
            1.0,
            ADAPTER_AUTO,
        );
        assert_eq!(u1.active_adapter_name, "Ethernet");

        // Real burst on Wi-Fi (50 KB/s vs 1 KB/s) switches immediately.
        let u2 = tracker.update(
            &[
                make_adapter(10, 10, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 53_000, 0),
                make_adapter(20, 20, "Ethernet", true, true, "192.168.1.6", "192.168.1.1", 3000, 0),
            ],
            1.0,
            ADAPTER_AUTO,
        );
        assert_eq!(u2.active_adapter_name, "Wi-Fi");
    }

    #[test]
    fn all_active_falls_back_to_virtual_only_when_no_physical_up() {
        let mut tracker = NetworkTracker::new();
        let eth_down = make_adapter(1, 1, "Ethernet", true, false, "", "", 0, 0);
        let vpn = make_adapter(2, 2, "Tailscale", false, true, "100.64.0.5", "100.64.0.1", 0, 0);
        tracker.seed(&[eth_down.clone(), vpn]);

        let vpn2 = make_adapter(2, 2, "Tailscale", false, true, "100.64.0.5", "100.64.0.1", 8000, 4000);
        let u = tracker.update(&[eth_down, vpn2], 1.0, ADAPTER_ALL);
        assert_eq!(u.active_adapter_name, "All Active (1)");
        assert_eq!(u.active_adapter_desc, "Tailscale");
        assert_eq!(u.delta_down_bytes, 8000);
        assert_eq!(u.delta_up_bytes, 4000);
    }

    #[test]
    fn legacy_if_index_selection_still_matches() {
        let mut tracker = NetworkTracker::new();
        let nic = make_adapter(0x0006_0000_0000_0001, 17, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 0, 0);
        tracker.seed(&[nic]);

        let nic2 = make_adapter(0x0006_0000_0000_0001, 17, "Wi-Fi", true, true, "192.168.1.5", "192.168.1.1", 2500, 1200);
        let u = tracker.update(&[nic2], 1.0, "17");
        assert_eq!(u.active_adapter_name, "Wi-Fi");
        assert_eq!(u.delta_down_bytes, 2500);
    }
}
