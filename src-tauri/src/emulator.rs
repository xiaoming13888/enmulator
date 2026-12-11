use crate::sdk;
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::Mutex;
use std::time::Duration;

/// How long to watch a freshly spawned emulator before declaring it alive.
/// A wrong-ABI emulator panics and exits within milliseconds, so 1s is
/// ample to catch an immediate failure while adding no perceptible delay
/// to a healthy start.
const START_GRACE: Duration = Duration::from_secs(1);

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
        if headless {
            cmd.arg("-no-window");
            // No window to show, and no audio device to grab
            // (avoids the emulator seizing the mic / Bluetooth headset).
            cmd.arg("-no-audio");
        }
        cmd.arg("-no-boot-anim");
        cmd.arg("-no-snapshot-save");
        cmd.arg("-no-snapshot-load");
        // Writable system overlay — required for `adb remount` (overlayfs) so the
        // identity can be persisted into /system/build.prop across reboots.
        cmd.arg("-writable-system");

        // NOTE: identity properties (persist.radio.* / gsm.*) must NOT be
        // passed via `-prop`: the emulator only accepts properties with
        // the `qemu_prop` SELinux label there, so radio/gsm properties
        // are silently ignored (beta.128 bug). The modem simulator also
        // hardcodes its IMEI and never reads persist.radio.imei, so a
        // custom IMEI cannot reach Settings through properties at all.
        // Identity is applied at runtime after boot instead.
        //
        // Explicitly enable the modem simulator backend (it is on by
        // default in advancedFeatures.ini, but a user-level feature
        // override could have turned it off, which leaves the radio
        // HAL with no modem to answer AT+CGSN and Settings shows
        // IMEI Unknown).
        cmd.arg("-feature").arg("ModemSimulator");

        // Enable KVM hardware acceleration on Linux
        #[cfg(target_os = "linux")]
        if std::path::Path::new("/dev/kvm").exists() {
            cmd.arg("-accel").arg("on");
        }

        // Pipe stderr so an immediate failure (e.g. the QEMU PANIC when an
        // arm64 AVD is started on an x86_64 host) can be surfaced instead
        // of swallowed. Previously stdio was inherited and the exit status
        // was never checked, so clicking Start on such an AVD looked like
        // nothing happened at all.
        cmd.stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("Failed to start: {}", e))?;

        // Grace period: if the child has already exited, it failed to boot
        // — return its stderr as the error instead of marking it "running".
        let deadline = std::time::Instant::now() + START_GRACE;
        let mut exited = None;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    exited = Some(status);
                    break;
                }
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(format!("Failed to start: {}", e)),
            }
        }
        if let Some(status) = exited {
            let mut detail = String::new();
            if let Some(mut err_pipe) = child.stderr.take() {
                let _ = err_pipe.read_to_string(&mut detail);
            }
            let detail = detail.trim();
            if detail.is_empty() {
                return Err(format!(
                    "模拟器启动后立即退出（退出码：{}），未输出错误信息。请检查系统镜像的 ABI 是否与本机架构匹配。",
                    status
                ));
            }
            // Keep the message readable: the emulator can dump pages of
            // output, the decisive lines are usually at the end.
            const MAX_ERR_CHARS: usize = 2000;
            let shown: String = if detail.chars().count() > MAX_ERR_CHARS {
                detail.chars().skip(detail.chars().count() - MAX_ERR_CHARS).collect()
            } else {
                detail.to_string()
            };
            return Err(format!("模拟器启动失败：{}", shown));
        }

        // Still alive past the grace period: drain stderr on a background
        // thread so a full pipe can never block the emulator later. (The
        // read end must not simply be dropped — the child would get EPIPE
        // on its next stderr write.)
        if let Some(mut err_pipe) = child.stderr.take() {
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    match err_pipe.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => continue,
                    }
                }
            });
        }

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

    /// Build a fake SDK whose `emulator/emulator` binary runs `body`:
    /// a shell script written into the fake emulator executable.
    fn fake_emulator_sdk(dir: &PathBuf, body: &str) -> PathBuf {
        let emu_dir = dir.join("emulator");
        std::fs::create_dir_all(&emu_dir).unwrap();
        let emu = emu_dir.join("emulator");
        let mut f = std::fs::File::create(&emu).unwrap();
        writeln!(f, "#!/bin/sh").unwrap();
        writeln!(f, "{}", body).unwrap();
        drop(f);
        std::fs::set_permissions(&emu, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir.clone()
    }

    #[test]
    fn start_returns_stderr_when_emulator_exits_immediately() {
        // Reproduces the Gamma_Instance failure: a wrong-ABI emulator
        // panics on stderr and exits at once. start() must surface the
        // message instead of reporting success.
        let dir = tmp_dir("start-panic");
        let sdk = fake_emulator_sdk(
            &dir,
            "echo \"PANIC: Avd's CPU Architecture 'arm64' is not supported by the QEMU2 emulator on x86_64 host\" >&2; exit 1",
        );
        let store = EmulatorStore::new(&[]);
        let err = store.start(&sdk, "enmulator_gamma_instance", false).unwrap_err();
        assert!(err.contains("PANIC"), "stderr is surfaced: {}", err);
        assert!(err.contains("arm64"), "stderr names the bad ABI: {}", err);
        assert!(!store.processes.lock().unwrap().contains_key("enmulator_gamma_instance"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_returns_error_without_stderr_when_child_exits_silently() {
        let dir = tmp_dir("start-silent-exit");
        let sdk = fake_emulator_sdk(&dir, "exit 3");
        let store = EmulatorStore::new(&[]);
        let err = store.start(&sdk, "enmulator_silent", false).unwrap_err();
        assert!(err.contains("立即退出"), "silent early exit is still an error: {}", err);
        assert!(!store.processes.lock().unwrap().contains_key("enmulator_silent"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_succeeds_when_emulator_survives_grace_period() {
        let dir = tmp_dir("start-ok");
        let sdk = fake_emulator_sdk(&dir, "sleep 30");
        let store = EmulatorStore::new(&[]);
        let port = store.start(&sdk, "enmulator_healthy", false).unwrap();
        assert!(port >= 5554);
        assert!(store.has_live_process("enmulator_healthy"));
        // Clean up the sleeper.
        let mut child = store
            .processes
            .lock()
            .unwrap()
            .remove("enmulator_healthy")
            .unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_passes_no_window_when_headless() {
        // Regression (beta.124): the GUI Start must open no emulator
        // window — default_headless is wired through to start().
        let dir = tmp_dir("start-headless");
        let args_file = dir.join("args.txt");
        let sdk = fake_emulator_sdk(
            &dir,
            &format!("echo \"$@\" > \"{}\"; sleep 30", args_file.display()),
        );
        let store = EmulatorStore::new(&[]);
        let port = store.start(&sdk, "enmulator_headless", true).unwrap();
        assert!(port >= 5554);
        let args = std::fs::read_to_string(&args_file).unwrap();
        assert!(
            args.contains("-no-window"),
            "headless start must pass -no-window, got: {}",
            args
        );
        assert!(
            args.contains("-no-audio"),
            "headless start must pass -no-audio, got: {}",
            args
        );
        assert!(
            args.contains("-feature ModemSimulator"),
            "start must explicitly enable ModemSimulator, got: {}",
            args
        );
        assert!(
            !args.contains("-prop"),
            "start must not inject identity via -prop (illegal qemu_prop label), got: {}",
            args
        );
        let mut child = store
            .processes
            .lock()
            .unwrap()
            .remove("enmulator_headless")
            .unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_omits_no_window_when_not_headless() {
        let dir = tmp_dir("start-windowed");
        let args_file = dir.join("args.txt");
        let sdk = fake_emulator_sdk(
            &dir,
            &format!("echo \"$@\" > \"{}\"; sleep 30", args_file.display()),
        );
        let store = EmulatorStore::new(&[]);
        let port = store.start(&sdk, "enmulator_windowed", false).unwrap();
        assert!(port >= 5554);
        let args = std::fs::read_to_string(&args_file).unwrap();
        assert!(
            !args.contains("-no-window"),
            "windowed start must not pass -no-window, got: {}",
            args
        );
        let mut child = store
            .processes
            .lock()
            .unwrap()
            .remove("enmulator_windowed")
            .unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
