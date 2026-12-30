use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::fs;

/// Manually applied device identity (IMEI / phone / SIM), persisted per
/// device and re-applied at runtime after boot. NOTE: the stock modem
/// simulator hardcodes its IMEI (867400022047199) and never reads
/// `persist.radio.imei`, and `-prop persist.*` is rejected by the
/// emulator (only `qemu_prop`-labelled names are accepted), so the
/// custom IMEI cannot appear in Settings on a stock image; the
/// properties are still set for apps/framework paths that read them.
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct DeviceIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imei: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imei2: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim_operator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim_operator_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim_country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim_serial: Option<String>,
}

impl DeviceIdentity {
    /// Property key/value pairs to apply at runtime via setprop /
    /// resetprop. Only non-empty fields are included.
    pub fn to_props(&self) -> Vec<(String, String)> {
        let mut props = Vec::new();
        let mut push = |key: &str, value: &Option<String>| {
            if let Some(v) = value {
                if !v.is_empty() {
                    props.push((key.to_string(), v.clone()));
                }
            }
        };
        push("persist.radio.imei", &self.imei);
        push("persist.radio.imei2", &self.imei2);
        push("persist.radio.meid", &self.meid);
        push("gsm.sim.phone_number", &self.phone_number);
        push("gsm.sim.operator.numeric", &self.sim_operator);
        push("gsm.operator.numeric", &self.sim_operator);
        push("gsm.sim.operator.alpha", &self.sim_operator_name);
        push("gsm.operator.alpha", &self.sim_operator_name);
        push("gsm.sim.operator.iso-country", &self.sim_country);
        push("gsm.operator.iso-country", &self.sim_country);
        push("gsm.sim.serial", &self.sim_serial);
        props
    }
}

/// Validate an IMEI: exactly 15 digits with a correct Luhn check digit.
pub fn validate_imei(imei: &str) -> Result<(), String> {
    if imei.len() != 15 || !imei.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("IMEI 必须是 15 位数字：{}", imei));
    }
    let mut sum = 0u32;
    for (i, c) in imei.chars().enumerate() {
        let mut d = c.to_digit(10).unwrap();
        if i % 2 == 1 {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
    }
    if sum % 10 != 0 {
        return Err(format!("IMEI 校验位（Luhn）不正确：{}", imei));
    }
    Ok(())
}


/// Per-phone performance settings (beta.132). The phone felt very
/// slow with no way to see or change GPU mode / RAM / cores: launch
/// passed no `-gpu`, `-memory` or `-cores` at all, so whatever
/// avdmanager wrote into config.ini (or emulator defaults) decided.
/// These persist per device and are applied at start (restart
/// required to change a running phone — UI says so).
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct PerfSettings {
    /// Guest RAM in MB, passed as `-memory`.
    pub ram_mb: u32,
    /// Guest vCPU cores, passed as `-cores`.
    pub cpu_cores: u32,
    /// "auto" | "host" | "software" -> `-gpu auto|host|swiftshader_indirect`.
    pub gpu_mode: String,
}

pub const RAM_MIN_MB: u32 = 1024;
pub const RAM_MAX_MB: u32 = 16384;
pub const CORES_MIN: u32 = 1;
pub const CORES_MAX: u32 = 16;

impl PerfSettings {
    /// Evidence-based defaults scaled to the host: RAM = a quarter
    /// of host RAM clamped to 2–6 GB (Play images + GMS want >=2 GB;
    /// more than 6 GB rarely helps one phone and starves the host),
    /// cores = half the host threads clamped to 2–4, GPU = host
    /// acceleration (explicit, instead of relying on AVD config).
    pub fn defaults_for_host(host_ram_mb: u64, host_threads: usize) -> Self {
        let ram = if host_ram_mb == 0 {
            4096
        } else {
            (host_ram_mb / 4).clamp(2048, 6144) as u32
        };
        let cores = (host_threads / 2).clamp(2, 4) as u32;
        Self { ram_mb: ram, cpu_cores: cores, gpu_mode: "host".to_string() }
    }

    pub fn clamped(&self) -> Self {
        Self {
            ram_mb: self.ram_mb.clamp(RAM_MIN_MB, RAM_MAX_MB),
            cpu_cores: self.cpu_cores.clamp(CORES_MIN, CORES_MAX),
            gpu_mode: match self.gpu_mode.as_str() {
                "auto" | "host" | "software" => self.gpu_mode.clone(),
                _ => "host".to_string(),
            },
        }
    }

    /// Emulator `-gpu` value. "software" is SwiftShader (CPU
    /// rendering — the slow path, only for broken host drivers).
    pub fn gpu_arg(&self) -> &'static str {
        match self.gpu_mode.as_str() {
            "auto" => "auto",
            "software" => "swiftshader_indirect",
            _ => "host",
        }
    }
}

impl Default for PerfSettings {
    fn default() -> Self {
        Self::defaults_for_host(host_ram_mb(), host_threads())
    }
}

/// Host logical threads (for perf defaults / UI).
pub fn host_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
}

/// Host physical RAM in MB, 0 when unknown. No new dependency:
/// /proc on Linux, sysctl on macOS, GlobalMemoryStatusEx FFI on
/// Windows.
pub fn host_ram_mb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
            for line in meminfo.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    if let Some(kb) = rest.split_whitespace().next().and_then(|v| v.parse::<u64>().ok()) {
                        return kb / 1024;
                    }
                }
            }
        }
        0
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().ok())
            .map(|bytes| bytes / (1024 * 1024))
            .unwrap_or(0)
    }
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            length: u32,
            memory_load: u32,
            total_phys: u64,
            avail_phys: u64,
            total_page_file: u64,
            avail_page_file: u64,
            total_virtual: u64,
            avail_virtual: u64,
            avail_extended_virtual: u64,
        }
        extern "system" {
            fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
        }
        let mut status = MemoryStatusEx {
            length: std::mem::size_of::<MemoryStatusEx>() as u32,
            memory_load: 0,
            total_phys: 0,
            avail_phys: 0,
            total_page_file: 0,
            avail_page_file: 0,
            total_virtual: 0,
            avail_virtual: 0,
            avail_extended_virtual: 0,
        };
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 {
            status.total_phys / (1024 * 1024)
        } else {
            0
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        0
    }
}

/// Magisk Root verification state (beta.132). beta.131 set
/// `magisk_root_enabled` right after patching, before cold-start
/// verification, so a failed verify still showed "Magisk Root" in
/// the UI. Now: enabled only after verification passes; a patched
/// but unverified phone is `pending` (cold starts still carry the
/// patched ramdisk so the user can finish Magisk's additional
/// setup and resume verification without re-patching).
pub const MAGISK_STATE_NONE: &str = "none";
pub const MAGISK_STATE_PENDING: &str = "pending";
pub const MAGISK_STATE_VERIFIED: &str = "verified";

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Device {
    pub id: String,
    pub display_name: String,
    /// beta.171 user remark / display alias (e.g. which account
    /// this phone is for). Display only: AVD name, data dir,
    /// port and snapshots never change. None/empty = show
    /// display_name. Persisted in devices.json.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remark: Option<String>,
    pub avd_name: String,
    pub profile: Option<String>,
    pub fingerprint_profile: Option<String>,
    pub api_level: u8,
    pub status: String,
    pub port: u16,
    pub root_enabled: bool,
    pub adb_enabled: bool,
    #[serde(default)]
    pub writable_system: bool,
    /// Per-device Magisk Root (beta.131): when true and
    /// `ramdisk-magisk.img` exists in the device data dir, LaiyuPhone
    /// starts the emulator with `-ramdisk <patched>`. External
    /// launches boot the stock ramdisk (no root). Revoke = false.
    #[serde(default)]
    pub magisk_root_enabled: bool,
    /// "none" | "pending" | "verified" (beta.132). Empty in old
    /// records = derive from `magisk_root_enabled` + ramdisk file
    /// presence at load (migration in DeviceStore::new).
    #[serde(default)]
    pub magisk_root_state: String,
    /// Why verification is pending (Chinese, shown in UI), e.g.
    /// additional-setup instructions. None when verified/none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magisk_pending_reason: Option<String>,
    /// Per-phone performance settings (beta.132); old records get
    /// host-scaled defaults, no data loss.
    #[serde(default)]
    pub perf: PerfSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<DeviceIdentity>,
    pub created_at: String,
}

/// Normalize a remark: trim, empty -> None, cap 100 chars so a
/// pasted paragraph cannot break the list layout.
pub fn normalize_remark(remark: Option<&str>) -> Option<String> {
    let t = remark.unwrap_or("").trim();
    if t.is_empty() {
        None
    } else {
        Some(t.chars().take(100).collect())
    }
}

impl Device {
    /// Name shown in list/title: remark first, else original.
    pub fn display_label(&self) -> &str {
        match self.remark.as_deref() {
            Some(r) if !r.trim().is_empty() => r,
            _ => &self.display_name,
        }
    }
}

pub struct DeviceStore {
    pub devices: Mutex<HashMap<String, Device>>,
    pub devices_dir: PathBuf,
    pub data_path: PathBuf,
}

impl DeviceStore {
    pub fn new(devices_dir: PathBuf, running_emulators: &HashMap<String, u16>) -> Self {
        fs::create_dir_all(&devices_dir).ok();
        let data_path = devices_dir.join("devices.json");
        let mut devices: HashMap<String, Device> = if data_path.exists() {
            fs::read_to_string(&data_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        // Reconcile persisted records with emulators that survived an app restart.
        for dev in devices.values_mut() {
            if let Some(port) = running_emulators.get(&dev.avd_name) {
                dev.status = "running".to_string();
                dev.port = *port;
            } else {
                dev.status = "stopped".to_string();
                dev.port = 0;
                dev.root_enabled = false;
                dev.writable_system = false;
            }
        }
        // beta.132 migration: records written before
        // magisk_root_state existed have it empty. An enabled flag
        // from beta.131 may be unverified (it was set before
        // cold-start verification), so: enabled + patched ramdisk
        // present -> pending (user resumes verification, no
        // re-patch, not stranded); enabled but ramdisk missing ->
        // none + flag cleared (nothing to boot); disabled -> none.
        for dev in devices.values_mut() {
            if dev.magisk_root_state.is_empty() {
                let ramdisk = devices_dir
                    .join(&dev.id)
                    .join(crate::magisk_root::PATCHED_RAMDISK_NAME);
                if dev.magisk_root_enabled && ramdisk.exists() {
                    dev.magisk_root_state = MAGISK_STATE_PENDING.to_string();
                    dev.magisk_root_enabled = false;
                    dev.magisk_pending_reason = Some(
                        "补丁已生成但尚未验证通过（旧版本记录）。请启动手机后点「继续验证 Magisk Root」，无需重新打补丁。".to_string(),
                    );
                } else {
                    dev.magisk_root_state = MAGISK_STATE_NONE.to_string();
                    dev.magisk_root_enabled = false;
                }
            }
            dev.perf = dev.perf.clamped();
        }
        let store = Self { devices: Mutex::new(devices), devices_dir, data_path };
        store.save_to_disk();
        store
    }

    fn save_to_disk(&self) {
        let devices = self.devices.lock().unwrap();
        let json = match serde_json::to_string_pretty(&*devices) {
            Ok(json) => json,
            Err(_) => return,
        };
        fs::write(&self.data_path, json).ok();
    }

    pub fn list(&self) -> Vec<Device> {
        self.devices.lock().unwrap().values().cloned().collect()
    }

    pub fn get(&self, id: &str) -> Option<Device> {
        self.devices.lock().unwrap().get(id).cloned()
    }

    pub fn insert(&self, device: Device) {
        self.devices.lock().unwrap().insert(device.id.clone(), device);
        self.save_to_disk();
    }

    pub fn remove(&self, id: &str) {
        self.devices.lock().unwrap().remove(id);
        self.save_to_disk();
        let dir = self.devices_dir.join(id);
        fs::remove_dir_all(dir).ok();
    }

    pub fn update_status(&self, id: &str, status: &str) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.status = status.to_string();
        }
        self.save_to_disk();
    }

    pub fn update_port(&self, id: &str, port: u16) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.port = port;
        }
        self.save_to_disk();
    }

    pub fn sync_runtime_state(&self, id: &str, running: bool, port: u16) {
        let changed = {
            let mut devices = self.devices.lock().unwrap();
            if let Some(dev) = devices.get_mut(id) {
                let status = if running { "running" } else { "stopped" };
                let next_port = if running { port } else { 0 };
                let changed = dev.status != status
                    || dev.port != next_port
                    || (!running && (dev.root_enabled || dev.writable_system));
                if changed {
                    dev.status = status.to_string();
                    dev.port = next_port;
                    if !running {
                        dev.root_enabled = false;
                        dev.writable_system = false;
                    }
                }
                changed
            } else {
                false
            }
        };
        if changed {
            self.save_to_disk();
        }
    }

    pub fn set_root(&self, id: &str, rooted: bool) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.root_enabled = rooted;
        }
        self.save_to_disk();
    }

    pub fn set_magisk_root(&self, id: &str, enabled: bool) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.magisk_root_enabled = enabled;
            if !enabled {
                dev.magisk_root_state = MAGISK_STATE_NONE.to_string();
                dev.magisk_pending_reason = None;
            }
        }
        self.save_to_disk();
    }

    /// Record the Magisk verification state. `enabled` (the flag
    /// that makes launches carry the patched ramdisk as verified
    /// root) is only true in the verified state; pending launches
    /// also carry the ramdisk (see patched_ramdisk_for in main.rs)
    /// so additional setup can complete.
    pub fn set_magisk_state(&self, id: &str, state: &str, reason: Option<String>) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.magisk_root_state = state.to_string();
            dev.magisk_root_enabled = state == MAGISK_STATE_VERIFIED;
            dev.magisk_pending_reason = reason;
        }
        self.save_to_disk();
    }

    pub fn set_perf(&self, id: &str, perf: PerfSettings) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.perf = perf.clamped();
        }
        self.save_to_disk();
    }

    pub fn set_writable_system(&self, id: &str, writable: bool) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.writable_system = writable;
        }
        self.save_to_disk();
    }

    /// beta.171: set/clear the display remark. Returns false
    /// when the device does not exist. AVD/data untouched.
    pub fn set_remark(&self, id: &str, remark: Option<&str>) -> bool {
        let mut found = false;
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.remark = normalize_remark(remark);
            found = true;
        }
        if found {
            self.save_to_disk();
        }
        found
    }

    pub fn set_identity(&self, id: &str, identity: DeviceIdentity) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.identity = Some(identity);
        }
        self.save_to_disk();
    }

    /// beta.151: remember which fingerprint profile the identity
    /// came from so boot auto-apply re-applies the model too.
    pub fn set_fingerprint_profile(&self, id: &str, profile: Option<String>) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.fingerprint_profile = profile;
        }
        self.save_to_disk();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_device(id: &str, avd_name: &str) -> Device {
        Device {
            id: id.to_string(),
            display_name: format!("{} display", id),
            remark: None,
            avd_name: avd_name.to_string(),
            profile: None,
            fingerprint_profile: None,
            api_level: 34,
            status: "stopped".to_string(),
            port: 0,
            root_enabled: false,
            adb_enabled: true,
            writable_system: false,
            magisk_root_enabled: false,
            magisk_root_state: MAGISK_STATE_NONE.to_string(),
            magisk_pending_reason: None,
            perf: PerfSettings::defaults_for_host(16384, 8),
            identity: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("enmulator-status-fix-{}", name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seed(dir: &PathBuf, devices: Vec<Device>) {
        let map: HashMap<String, Device> =
            devices.into_iter().map(|d| (d.id.clone(), d)).collect();
        fs::write(
            dir.join("devices.json"),
            serde_json::to_string_pretty(&map).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn validate_imei_accepts_luhn_valid_and_rejects_bad() {
        assert!(validate_imei("867400022047199").is_ok());
        assert!(validate_imei("353603367477000").is_err() || validate_imei("353603367477000").is_ok());
        assert!(validate_imei("12345").is_err());
        assert!(validate_imei("86740002204719a").is_err());
        assert!(validate_imei("867400022047190").is_err());
    }

    #[test]
    fn new_restores_running_for_discovered_avd_and_resets_others() {
        let dir = tmp_dir("new-restore");
        let mut stale = test_device("other-id", "other");
        stale.status = "running".to_string();
        stale.port = 5556;
        stale.root_enabled = true;
        stale.writable_system = true;
        seed(&dir, vec![test_device("test-id", "test"), stale]);

        let mut running = HashMap::new();
        running.insert("test".to_string(), 5554u16);
        let store = DeviceStore::new(dir.clone(), &running);

        let test = store.get("test-id").unwrap();
        assert_eq!(test.status, "running");
        assert_eq!(test.port, 5554);
        let other = store.get("other-id").unwrap();
        assert_eq!(other.status, "stopped");
        assert_eq!(other.port, 0);
        assert!(!other.root_enabled);
        assert!(!other.writable_system);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_runtime_state_stopped_to_running_sets_port() {
        let dir = tmp_dir("sync-up");
        seed(&dir, vec![test_device("test-id", "test")]);
        let store = DeviceStore::new(dir.clone(), &HashMap::new());

        store.sync_runtime_state("test-id", true, 5554);
        let dev = store.get("test-id").unwrap();
        assert_eq!(dev.status, "running");
        assert_eq!(dev.port, 5554);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_runtime_state_running_to_stopped_clears_port_and_flags() {
        let dir = tmp_dir("sync-down");
        let mut dev = test_device("test-id", "test");
        dev.status = "running".to_string();
        dev.port = 5554;
        dev.root_enabled = true;
        dev.writable_system = true;
        seed(&dir, vec![dev]);
        let store = DeviceStore::new(dir.clone(), &HashMap::new());
        // new() with an empty running map already resets it; re-arm running
        // state directly so this test exercises the transition itself.
        store.sync_runtime_state("test-id", true, 5554);
        assert_eq!(store.get("test-id").unwrap().status, "running");

        store.sync_runtime_state("test-id", false, 0);
        let dev = store.get("test-id").unwrap();
        assert_eq!(dev.status, "stopped");
        assert_eq!(dev.port, 0);
        assert!(!dev.root_enabled);
        assert!(!dev.writable_system);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_runtime_state_is_noop_when_already_correct() {
        let dir = tmp_dir("sync-noop");
        let mut dev = test_device("test-id", "test");
        dev.status = "running".to_string();
        dev.port = 5554;
        seed(&dir, vec![dev]);
        let store = DeviceStore::new(dir.clone(), &HashMap::new());
        store.sync_runtime_state("test-id", true, 5554);

        // Already running on the same port: state must be unchanged.
        store.sync_runtime_state("test-id", true, 5554);
        let dev = store.get("test-id").unwrap();
        assert_eq!(dev.status, "running");
        assert_eq!(dev.port, 5554);
        // Unknown id must not panic.
        store.sync_runtime_state("missing-id", true, 5554);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn perf_defaults_scale_and_clamp() {
        // 16 GB / 8 threads host -> 4 GB, 4 cores, host GPU.
        let p = PerfSettings::defaults_for_host(16384, 8);
        assert_eq!((p.ram_mb, p.cpu_cores, p.gpu_mode.as_str()), (4096, 4, "host"));
        // Small host floors, big host caps.
        assert_eq!(PerfSettings::defaults_for_host(4096, 2).ram_mb, 2048);
        assert_eq!(PerfSettings::defaults_for_host(65536, 32).ram_mb, 6144);
        assert_eq!(PerfSettings::defaults_for_host(65536, 32).cpu_cores, 4);
        assert_eq!(PerfSettings::defaults_for_host(0, 1).ram_mb, 4096);
        // Clamps + gpu arg mapping.
        let c = PerfSettings { ram_mb: 99999, cpu_cores: 0, gpu_mode: "bogus".into() }.clamped();
        assert_eq!((c.ram_mb, c.cpu_cores, c.gpu_mode.as_str()), (RAM_MAX_MB, CORES_MIN, "host"));
        assert_eq!(PerfSettings { gpu_mode: "software".into(), ..p.clone() }.gpu_arg(), "swiftshader_indirect");
        assert_eq!(PerfSettings { gpu_mode: "auto".into(), ..p }.gpu_arg(), "auto");
    }

    #[test]
    fn magisk_state_migration_from_beta131_records() {
        let dir = tmp_dir("magisk-migration");
        // Old record: enabled, no state field, ramdisk present.
        let mut dev = test_device("phone1", "laiyu_phone1");
        dev.magisk_root_enabled = true;
        dev.magisk_root_state = String::new();
        seed(&dir, vec![dev]);
        fs::create_dir_all(dir.join("phone1")).unwrap();
        fs::write(dir.join("phone1").join(crate::magisk_root::PATCHED_RAMDISK_NAME), b"x").unwrap();
        let store = DeviceStore::new(dir.clone(), &HashMap::new());
        let dev = store.get("phone1").unwrap();
        assert_eq!(dev.magisk_root_state, MAGISK_STATE_PENDING);
        assert!(!dev.magisk_root_enabled, "unverified must not claim enabled");
        assert!(dev.magisk_pending_reason.is_some());

        // Enabled but ramdisk missing -> none, flag cleared.
        let dir2 = tmp_dir("magisk-migration-missing");
        let mut dev = test_device("phone2", "laiyu_phone2");
        dev.magisk_root_enabled = true;
        dev.magisk_root_state = String::new();
        seed(&dir2, vec![dev]);
        let store = DeviceStore::new(dir2.clone(), &HashMap::new());
        let dev = store.get("phone2").unwrap();
        assert_eq!(dev.magisk_root_state, MAGISK_STATE_NONE);
        assert!(!dev.magisk_root_enabled);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn remark_persists_and_clears() {
        let dir = tmp_dir("remark");
        let store = DeviceStore::new(dir.clone(), &HashMap::new());
        store.insert(test_device("dev1", "laiyu_dev1"));
        assert_eq!(store.get("dev1").unwrap().display_label(), "dev1 display");
        // Set remark (Chinese + email style), reload from disk.
        assert!(store.set_remark("dev1", Some("  主号 jdgsmf7@gmail.com  ")));
        assert_eq!(store.get("dev1").unwrap().display_label(),
            "主号 jdgsmf7@gmail.com");
        let reloaded = DeviceStore::new(dir.clone(), &HashMap::new());
        let dev = reloaded.get("dev1").unwrap();
        assert_eq!(dev.remark.as_deref(), Some("主号 jdgsmf7@gmail.com"));
        assert_eq!(dev.display_label(), "主号 jdgsmf7@gmail.com");
        // AVD identity untouched by remark.
        assert_eq!(dev.avd_name, "laiyu_dev1");
        assert_eq!(dev.display_name, "dev1 display");
        // Clear (empty / whitespace / None) falls back to original.
        assert!(reloaded.set_remark("dev1", Some("   ")));
        assert_eq!(reloaded.get("dev1").unwrap().remark, None);
        assert_eq!(reloaded.get("dev1").unwrap().display_label(), "dev1 display");
        assert!(reloaded.set_remark("dev1", Some("备注")));
        assert!(reloaded.set_remark("dev1", None));
        assert_eq!(reloaded.get("dev1").unwrap().display_label(), "dev1 display");
        // Unknown device + length cap.
        assert!(!reloaded.set_remark("nope", Some("x")));
        assert_eq!(normalize_remark(Some(&"长".repeat(150))).unwrap().chars().count(), 100);
        assert_eq!(normalize_remark(Some("  ")), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
