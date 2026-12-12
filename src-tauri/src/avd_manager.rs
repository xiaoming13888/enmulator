use crate::sdk;
use crate::device::Device;
use std::fs;
use std::path::PathBuf;

/// Windows reserved filenames that cannot be used as directory names.
const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul",
    "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Sanitize a user-provided name into a safe device ID.
/// Keeps only alphanumeric and `-`. Everything else becomes `_`.
/// Rejects Windows reserved filenames (CON, NUL, COM1, etc.) by prefixing `dev_`.
pub fn sanitize_id(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    // Collapse consecutive underscores and trim leading/trailing ones
    let mut result = String::new();
    let mut prev_under = false;
    for c in s.chars() {
        if c == '_' {
            if !prev_under { result.push(c); }
            prev_under = true;
        } else {
            result.push(c);
            prev_under = false;
        }
    }
    let trimmed = result.trim_matches('_').to_string();

    // Prefix Windows reserved names to avoid filesystem errors on Windows
    if WINDOWS_RESERVED.contains(&trimmed.as_str()) {
        format!("dev_{}", trimmed)
    } else {
        trimmed
    }
}

/// Write the `~/.android/avd/<avd_name>.ini` pointer file that avdmanager expects
/// so the emulator can find the AVD by name. Required after a directory-level clone.
pub fn register_avd_at_path(avd_name: &str, avd_dir: &PathBuf) -> Result<(), String> {
    let home = dirs::home_dir().ok_or("Cannot determine home directory")?;
    let android_avd_dir = home.join(".android").join("avd");
    fs::create_dir_all(&android_avd_dir).map_err(|e| e.to_string())?;

    let ini_path = android_avd_dir.join(format!("{}.ini", avd_name));
    let avd_path_str = avd_dir.to_str().ok_or("AVD path is not valid UTF-8")?;
    // Android SDK expects forward slashes even on Windows
    let avd_path_fwd = avd_path_str.replace('\\', "/");
    let content = format!("path={}\npath.rel=avd/{}.avd\n", avd_path_fwd, avd_name);
    fs::write(&ini_path, content).map_err(|e| format!("Failed to write AVD ini: {}", e))?;

    // Update AvdId= in the clone's config.ini so it matches the new name
    let config_ini = avd_dir.join("config.ini");
    if config_ini.exists() {
        if let Ok(content) = fs::read_to_string(&config_ini) {
            let updated: String = content
                .lines()
                .map(|line| {
                    if line.starts_with("AvdId=") {
                        format!("AvdId={}", avd_name)
                    } else {
                        line.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let _ = fs::write(&config_ini, updated);
        }
    }
    Ok(())
}

/// Hardcoded fallback device IDs to try when creating an AVD.
/// We override resolution/DPI via config.ini afterward, so any modern device works.
const FALLBACK_DEVICE_IDS: &[&str] = &["pixel_6_pro", "pixel_6", "pixel_5", "pixel_4", "pixel", "Nexus_5X", "Nexus_5"];

/// ABIs the Android emulator can actually run on this host machine.
/// The emulator cannot run an arm64 system image on an x86_64 host (QEMU
/// panics immediately: "Avd's CPU Architecture 'arm64' is not supported by
/// the QEMU2 emulator on x86_64 host"), and an x86_64 image does not run on
/// ARM hosts either. Unknown hosts return an empty list = no restriction.
pub fn host_compatible_abis() -> &'static [&'static str] {
    match std::env::consts::ARCH {
        "x86_64" => &["x86_64", "x86"],
        "aarch64" => &["arm64-v8a", "armeabi-v7a"],
        "arm" => &["armeabi-v7a", "arm64-v8a"],
        _ => &[],
    }
}

/// Fail early with a clear Chinese message when the chosen system-image ABI
/// cannot run on this host. Called at the top of `create_avd` so both the
/// Tauri command and the REST endpoint reject an unrunnable AVD before
/// avdmanager is invoked (previously such an AVD was created fine and only
/// failed silently at start time).
pub fn check_abi_host_compatible(abi: &str) -> Result<(), String> {
    let allowed = host_compatible_abis();
    if allowed.is_empty() || allowed.contains(&abi) {
        return Ok(());
    }
    let os_name = match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        _ => "Linux",
    };
    Err(format!(
        "{} 镜像不能在 {} {} 电脑上运行，请选择 {} 镜像。",
        abi,
        os_name,
        std::env::consts::ARCH,
        allowed[0]
    ))
}

/// Pick a usable device ID from avdmanager. Returns the first match or a fallback.
fn pick_device_id(sdk_path: &PathBuf) -> String {
    if let Ok(defs) = list_device_definitions(sdk_path) {
        for &candidate in FALLBACK_DEVICE_IDS {
            if defs.iter().any(|d| d == candidate) {
                return candidate.to_string();
            }
        }
        if let Some(first) = defs.into_iter().next() {
            return first;
        }
    }
    // Last-resort hardcoded fallback
    "pixel_6_pro".to_string()
}

pub fn create_avd(
    sdk_path: &PathBuf,
    device_id: &str,
    display_name: &str,
    api_level: u8,
    abi: &str,
    tag: &str,
    fingerprint_profile: Option<String>,
    profile_resolution_w: Option<u16>,
    profile_resolution_h: Option<u16>,
    profile_dpi: Option<u16>,
    hardware_keyboard: bool,
    devices_dir: &PathBuf,
) -> Result<Device, String> {
    // Reject an ABI the host emulator cannot run before doing any work:
    // an arm64 AVD created on an x86_64 PC would panic at start time.
    check_abi_host_compatible(abi)?;

    let avd_name = format!("laiyu_{}", device_id);
    let avd_path = devices_dir.join(device_id);
    let avdmanager = sdk::get_avdmanager_path(sdk_path);

    let package = format!("system-images;android-{};{};{}", api_level, tag, abi);

    let device_def = pick_device_id(sdk_path);

    let avd_path_str = avd_path.to_str()
        .ok_or("AVD path contains invalid UTF-8")?
        .to_string();

    let output = sdk::sdk_command(&avdmanager)
        .args([
            "create", "avd", "--force",
            "--name", &avd_name,
            "--package", &package,
            "--device", &device_def,
            "--path", &avd_path_str,
        ])
        .output()
        .map_err(|e| format!("avdmanager error: {}", e))?;

    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).to_string());
    }

    // Override config.ini with profile resolution/DPI if provided
    if let (Some(w), Some(h), Some(d)) = (profile_resolution_w, profile_resolution_h, profile_dpi) {
        override_config_ini(&avd_path, w, h, d)?;
    }

    // Enable PC keyboard input in the emulator when requested
    set_hw_keyboard(&avd_path, hardware_keyboard)?;

    Ok(Device {
        id: device_id.to_string(),
        display_name: display_name.to_string(),
        avd_name,
        profile: Some(device_def),
        fingerprint_profile,
        api_level,
        status: "stopped".to_string(),
        port: 0,
        root_enabled: false,
        adb_enabled: true,
        writable_system: false,
        magisk_root_enabled: false,
        magisk_root_state: crate::device::MAGISK_STATE_NONE.to_string(),
        magisk_pending_reason: None,
        perf: crate::device::PerfSettings::default(),
        identity: None,
        created_at: chrono::Utc::now().to_rfc3339(),
    })
}

/// Override hw.lcd.width, hw.lcd.height, hw.lcd.density in the AVD's config.ini
fn override_config_ini(avd_path: &PathBuf, width: u16, height: u16, dpi: u16) -> Result<(), String> {
    let config_path = avd_path.join("config.ini");
    let content = fs::read_to_string(&config_path)
        .map_err(|e| format!("Failed to read config.ini: {}", e))?;

    let mut new_lines: Vec<String> = Vec::new();
    let mut found_width = false;
    let mut found_height = false;
    let mut found_density = false;

    for line in content.lines() {
        if line.starts_with("hw.lcd.width=") {
            new_lines.push(format!("hw.lcd.width={}", width));
            found_width = true;
        } else if line.starts_with("hw.lcd.height=") {
            new_lines.push(format!("hw.lcd.height={}", height));
            found_height = true;
        } else if line.starts_with("hw.lcd.density=") {
            new_lines.push(format!("hw.lcd.density={}", dpi));
            found_density = true;
        } else {
            new_lines.push(line.to_string());
        }
    }

    if !found_width {
        new_lines.push(format!("hw.lcd.width={}", width));
    }
    if !found_height {
        new_lines.push(format!("hw.lcd.height={}", height));
    }
    if !found_density {
        new_lines.push(format!("hw.lcd.density={}", dpi));
    }

    // Use platform-native line endings so the emulator doesn't get confused
    let eol = if cfg!(target_os = "windows") { "\r\n" } else { "\n" };
    fs::write(&config_path, new_lines.join(eol))
        .map_err(|e| format!("Failed to write config.ini: {}", e))?;

    Ok(())
}

/// Set hw.keyboard in the AVD's config.ini (yes = PC keyboard works in the emulator).
pub fn set_hw_keyboard(avd_path: &PathBuf, enable: bool) -> Result<(), String> {
    let config_path = avd_path.join("config.ini");
    let content = fs::read_to_string(&config_path)
        .map_err(|e| format!("Failed to read config.ini: {}", e))?;

    let value = if enable { "yes" } else { "no" };
    let mut new_lines: Vec<String> = Vec::new();
    let mut found = false;
    for line in content.lines() {
        if line.starts_with("hw.keyboard") {
            new_lines.push(format!("hw.keyboard={}", value));
            found = true;
        } else {
            new_lines.push(line.to_string());
        }
    }
    if !found {
        new_lines.push(format!("hw.keyboard={}", value));
    }

    let eol = if cfg!(target_os = "windows") { "\r\n" } else { "\n" };
    fs::write(&config_path, new_lines.join(eol))
        .map_err(|e| format!("Failed to write config.ini: {}", e))
}

/// Unregister an AVD from avdmanager. Called before deleting the AVD directory
/// to avoid orphaned .ini files in ~/.android/avd/.
pub fn delete_avd(sdk_path: &PathBuf, avd_name: &str) -> Result<(), String> {
    let avdmanager = sdk::get_avdmanager_path(sdk_path);
    let output = sdk::sdk_command(&avdmanager)
        .args(["delete", "avd", "--name", avd_name])
        .output()
        .map_err(|e| format!("avdmanager error: {}", e))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
    // Treat "not found" / "does not exist" as success — AVD was never registered
    if stderr.contains("not found") || stderr.contains("does not exist") || stderr.is_empty() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

pub fn list_device_definitions(sdk_path: &PathBuf) -> Result<Vec<String>, String> {
    let avdmanager = sdk::get_avdmanager_path(sdk_path);
    let output = sdk::sdk_command(&avdmanager)
        .args(["list", "device", "-c"])
        .output()
        .map_err(|e| format!("avdmanager error: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
}


/// Write perf settings into the AVD config.ini as well as passing
/// them as launch args (beta.132): config.ini is what external
/// launches (Android Studio) read, and hw.gpu.mode there can
/// otherwise contradict `-gpu`. Existing keys are replaced, other
/// lines preserved.
pub fn write_perf_config(avd_path: &PathBuf, perf: &crate::device::PerfSettings) -> Result<(), String> {
    let config_path = avd_path.join("config.ini");
    let content = fs::read_to_string(&config_path)
        .map_err(|e| format!("读取 config.ini 失败：{}", e))?;
    let perf = perf.clamped();
    let updates: Vec<(&str, String)> = vec![
        ("hw.ramSize", perf.ram_mb.to_string()),
        ("hw.cpu.ncore", perf.cpu_cores.to_string()),
        ("hw.gpu.enabled", "yes".to_string()),
        ("hw.gpu.mode", perf.gpu_arg().to_string()),
    ];
    let mut seen: Vec<&str> = Vec::new();
    let mut new_lines: Vec<String> = Vec::new();
    for line in content.lines() {
        let key = line.split('=').next().unwrap_or("").trim();
        if let Some((k, v)) = updates.iter().find(|(k, _)| *k == key) {
            new_lines.push(format!("{}={}", k, v));
            seen.push(k);
        } else {
            new_lines.push(line.to_string());
        }
    }
    for (k, v) in &updates {
        if !seen.contains(k) {
            new_lines.push(format!("{}={}", k, v));
        }
    }
    let eol = if cfg!(target_os = "windows") { "\r\n" } else { "\n" };
    fs::write(&config_path, new_lines.join(eol))
        .map_err(|e| format!("写入 config.ini 失败：{}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_abi_check_accepts_host_abi_and_rejects_arm_on_x86_64() {
        // This test runs on the build host; on x86_64 the emulator can only
        // run x86 images, on ARM only arm images. Assert both directions
        // relative to the actual host arch instead of hardcoding one.
        match std::env::consts::ARCH {
            "x86_64" => {
                assert!(check_abi_host_compatible("x86_64").is_ok());
                assert!(check_abi_host_compatible("x86").is_ok());
                let err = check_abi_host_compatible("arm64-v8a").unwrap_err();
                assert!(err.contains("arm64-v8a"), "error names the bad ABI: {}", err);
                assert!(err.contains("不能在"), "error is a clear Chinese message: {}", err);
                assert!(err.contains("x86_64"), "error points at a runnable ABI: {}", err);
            }
            "aarch64" | "arm" => {
                assert!(check_abi_host_compatible("arm64-v8a").is_ok());
                let err = check_abi_host_compatible("x86_64").unwrap_err();
                assert!(err.contains("x86_64"), "error names the bad ABI: {}", err);
                assert!(err.contains("不能在"), "error is a clear Chinese message: {}", err);
            }
            _ => {
                // Unknown host arch: no restriction.
                assert!(check_abi_host_compatible("arm64-v8a").is_ok());
                assert!(check_abi_host_compatible("x86_64").is_ok());
            }
        }
    }

    #[test]
    fn create_avd_rejects_unrunnable_abi_before_touching_avdmanager() {
        // A fake SDK dir with no tools at all: if the ABI check were not
        // first, create_avd would fail much later inside avdmanager.
        let dir = std::env::temp_dir().join("enmulator-fix123-create-avd");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let devices_dir = dir.join("devices");
        std::fs::create_dir_all(&devices_dir).unwrap();
        let bad_abi = if std::env::consts::ARCH == "x86_64" {
            "arm64-v8a"
        } else {
            "x86_64"
        };
        let err = create_avd(
            &dir, "gamma_instance", "Gamma_Instance", 34, bad_abi,
            "google_apis_playstore", None, None, None, None, false, &devices_dir,
        )
        .unwrap_err();
        assert!(err.contains("不能在"), "create_avd fails early with Chinese message: {}", err);
        // No AVD directory must have been created.
        assert!(!devices_dir.join("gamma_instance").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_perf_config_replaces_and_appends() {
        let dir = std::env::temp_dir().join("enmulator-perf-config-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.ini"), "hw.ramSize=2048\nAvdId=laiyu_x\nhw.gpu.mode=auto\n").unwrap();
        let perf = crate::device::PerfSettings { ram_mb: 4096, cpu_cores: 4, gpu_mode: "host".into() };
        write_perf_config(&dir, &perf).unwrap();
        let out = std::fs::read_to_string(dir.join("config.ini")).unwrap();
        assert!(out.contains("hw.ramSize=4096"), "{}", out);
        assert!(out.contains("hw.cpu.ncore=4"), "{}", out);
        assert!(out.contains("hw.gpu.mode=host"), "{}", out);
        assert!(out.contains("hw.gpu.enabled=yes"), "{}", out);
        assert!(out.contains("AvdId=laiyu_x"), "other lines preserved: {}", out);
        assert_eq!(out.matches("hw.ramSize=").count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
