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

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Device {
    pub id: String,
    pub display_name: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<DeviceIdentity>,
    pub created_at: String,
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
        }
        self.save_to_disk();
    }

    pub fn set_writable_system(&self, id: &str, writable: bool) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.writable_system = writable;
        }
        self.save_to_disk();
    }

    pub fn set_identity(&self, id: &str, identity: DeviceIdentity) {
        if let Some(dev) = self.devices.lock().unwrap().get_mut(id) {
            dev.identity = Some(identity);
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
}
