use crate::sdk;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Child;
use std::sync::Mutex;

pub struct EmulatorStore {
    pub processes: Mutex<HashMap<String, Child>>,
    next_port: Mutex<u16>,
}

impl EmulatorStore {
    pub fn new(existing_devices: &[crate::device::Device]) -> Self {
        let max_port = existing_devices
            .iter()
            .map(|d| d.port)
            .filter(|p| *p > 0)
            .max()
            .unwrap_or(5552);
        Self {
            processes: Mutex::new(HashMap::new()),
            next_port: Mutex::new(max_port.saturating_add(2)),
        }
    }

    pub fn start(
        &self,
        sdk_path: &PathBuf,
        avd_name: &str,
        headless: bool,
    ) -> Result<u16, String> {
        let emulator = sdk::get_emulator_path(sdk_path);
        let port = {
            let mut p = self.next_port.lock().unwrap();
            let current = *p;
            *p += 2;
            current
        };

        let mut cmd = sdk::new_command(&emulator);
        cmd.arg("-avd").arg(avd_name).arg("-port").arg(port.to_string());
        if headless { cmd.arg("-no-window"); }
        cmd.arg("-no-boot-anim");
        cmd.arg("-no-snapshot-save");
        cmd.arg("-no-snapshot-load");
        // Writable system overlay — required for `adb remount` (overlayfs) so the
        // identity can be persisted into /system/build.prop across reboots.
        cmd.arg("-writable-system");

        // Enable KVM hardware acceleration on Linux
        #[cfg(target_os = "linux")]
        if std::path::Path::new("/dev/kvm").exists() {
            cmd.arg("-accel").arg("on");
        }

        let child = cmd.spawn().map_err(|e| format!("Failed to start: {}", e))?;
        self.processes.lock().unwrap().insert(avd_name.to_string(), child);
        Ok(port)
    }

    pub fn stop(&self, sdk_path: &PathBuf, avd_name: &str, port: u16) {
        let adb = sdk::get_adb_path(sdk_path);
        let serial = format!("emulator-{}", port);
        let _ = sdk::new_command(&adb)
            .args(["-s", &serial, "emu", "avd", "snapshot", "delete", "default_boot"])
            .output();
        let _ = sdk::new_command(&adb).args(["-s", &serial, "emu", "kill"]).output();
        if let Some(mut child) = self.processes.lock().unwrap().remove(avd_name) {
            let _ = child.kill();
        }
    }

    pub fn is_alive(sdk_path: &PathBuf, port: u16) -> bool {
        let adb = sdk::get_adb_path(sdk_path);
        let serial = format!("emulator-{}", port);
        if let Ok(output) = sdk::new_command(&adb).args(["devices"]).output() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            // Match "<serial>\tdevice" so offline/unauthorized entries don't count as alive.
            return stdout.lines().any(|line| {
                let mut parts = line.split_whitespace();
                parts.next() == Some(serial.as_str()) && parts.next() == Some("device")
            });
        }
        false
    }

    /// Find Android emulators that are fully connected to ADB and map them to
    /// their AVD names. The console name is the stable link to our saved device
    /// records; ports can change when an emulator is started outside Enmulator.
    pub fn discover_running(sdk_path: &PathBuf) -> HashMap<String, u16> {
        let adb = sdk::get_adb_path(sdk_path);
        let Ok(output) = sdk::new_command(&adb).args(["devices"]).output() else {
            return HashMap::new();
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut running = HashMap::new();

        for line in stdout.lines() {
            let mut parts = line.split_whitespace();
            let Some(serial) = parts.next() else { continue };
            if parts.next() != Some("device") || !serial.starts_with("emulator-") {
                continue;
            }
            let Some(port) = serial.strip_prefix("emulator-").and_then(|p| p.parse::<u16>().ok()) else {
                continue;
            };
            let Ok(name_output) = sdk::new_command(&adb)
                .args(["-s", serial, "emu", "avd", "name"])
                .output()
            else {
                continue;
            };
            if !name_output.status.success() {
                continue;
            }
            let name_output = String::from_utf8_lossy(&name_output.stdout);
            let name = name_output
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && *line != "OK");
            if let Some(name) = name {
                running.insert(name.to_string(), port);
            }
        }

        running
    }

    /// Return true while a process launched by this manager is still starting
    /// or running. ADB may not list it until Android finishes booting.
    pub fn has_live_process(&self, avd_name: &str) -> bool {
        let mut processes = self.processes.lock().unwrap();
        let exited = match processes.get_mut(avd_name) {
            Some(child) => matches!(child.try_wait(), Ok(Some(_))),
            None => return false,
        };
        if exited {
            processes.remove(avd_name);
            false
        } else {
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("enmulator-status-fix-{}", name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Build a fake SDK whose `platform-tools/adb` prints canned output:
    /// one connected emulator, one offline, one unauthorized, one USB device.
    fn fake_sdk(dir: &PathBuf) -> PathBuf {
        let pt = dir.join("platform-tools");
        std::fs::create_dir_all(&pt).unwrap();
        let adb = pt.join("adb");
        let mut f = std::fs::File::create(&adb).unwrap();
        writeln!(f, "#!/bin/sh").unwrap();
        writeln!(f, "if [ \"$1\" = \"devices\" ]; then").unwrap();
        writeln!(f, "  printf 'List of devices attached\\nemulator-5554\\tdevice\\nemulator-5556\\toffline\\nemulator-5558\\tunauthorized\\n1234abcd\\tdevice\\n\\n'").unwrap();
        writeln!(f, "  exit 0").unwrap();
        writeln!(f, "fi").unwrap();
        writeln!(f, "if [ \"$1\" = \"-s\" ] && [ \"$3\" = \"emu\" ]; then").unwrap();
        writeln!(f, "  if [ \"$2\" = \"emulator-5554\" ]; then").unwrap();
        writeln!(f, "    printf 'test\\nOK\\n'").unwrap();
        writeln!(f, "    exit 0").unwrap();
        writeln!(f, "  fi").unwrap();
        writeln!(f, "  exit 1").unwrap();
        writeln!(f, "fi").unwrap();
        writeln!(f, "exit 1").unwrap();
        drop(f);
        std::fs::set_permissions(&adb, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir.clone()
    }

    #[test]
    fn discover_running_with_nonexistent_sdk_returns_empty_map() {
        let running =
            EmulatorStore::discover_running(&PathBuf::from("/nonexistent/sdk/does/not/exist"));
        assert!(running.is_empty());
    }

    #[test]
    fn discover_running_maps_only_connected_emulator_to_avd_name() {
        let dir = tmp_dir("discover");
        let sdk = fake_sdk(&dir);
        let running = EmulatorStore::discover_running(&sdk);
        assert_eq!(running.len(), 1);
        assert_eq!(running.get("test"), Some(&5554u16));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discover_running_with_empty_device_list_returns_empty_map() {
        let dir = tmp_dir("discover-empty");
        let pt = dir.join("platform-tools");
        std::fs::create_dir_all(&pt).unwrap();
        let adb = pt.join("adb");
        let mut f = std::fs::File::create(&adb).unwrap();
        writeln!(f, "#!/bin/sh").unwrap();
        writeln!(f, "printf 'List of devices attached\\n\\n'").unwrap();
        drop(f);
        std::fs::set_permissions(&adb, std::fs::Permissions::from_mode(0o755)).unwrap();
        let running = EmulatorStore::discover_running(&dir);
        assert!(running.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn has_live_process_true_for_live_child_and_false_after_exit() {
        let store = EmulatorStore::new(&[]);
        // Live child: `sleep` still running.
        let live = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        store
            .processes
            .lock()
            .unwrap()
            .insert("live-avd".to_string(), live);
        assert!(store.has_live_process("live-avd"));
        // Clean up the sleeper so the test does not leak a process.
        let mut child = store
            .processes
            .lock()
            .unwrap()
            .remove("live-avd")
            .unwrap();
        let _ = child.kill();
        let _ = child.wait();

        // Exited child: `true` returns immediately.
        let exited = std::process::Command::new("true").spawn().unwrap();
        store
            .processes
            .lock()
            .unwrap()
            .insert("dead-avd".to_string(), exited);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!store.has_live_process("dead-avd"));
        // Exited entry is pruned from the map.
        assert!(!store.processes.lock().unwrap().contains_key("dead-avd"));
        // Unknown AVD is not live.
        assert!(!store.has_live_process("no-such-avd"));
    }
}
