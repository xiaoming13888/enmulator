use crate::adb_bridge;
use crate::sdk;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct FingerprintProfile {
    pub name: String,
    pub brand: String,
    pub model: String,
    pub manufacturer: String,
    pub device: String,
    pub fingerprint: String,
    pub dpi: u16,
    pub resolution_w: u16,
    pub resolution_h: u16,
    // ── Identity / SIM — optional, default to empty string ──
    #[serde(default)]
    pub imei: String,
    #[serde(default)]
    pub imei2: String,
    #[serde(default)]
    pub meid: String,
    #[serde(default)]
    pub phone_number: String,
    #[serde(default)]
    pub sim_operator: String,
    #[serde(default)]
    pub sim_operator_name: String,
    #[serde(default)]
    pub sim_country: String,
    #[serde(default)]
    pub sim_serial: String,
    /// Android API level derived from the fingerprint's release
    /// (e.g. release "14" → 34). Computed on load, not stored in the
    /// profile JSON file. The wizard uses it to keep the system-image
    /// API in step 1 in sync with the profile: the backend overrides
    /// the image API from the profile when creating, so the download
    /// step must install the same package the create step will use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_level: Option<u8>,
}

pub fn list_profiles(profiles_dir: &PathBuf) -> Vec<FingerprintProfile> {
    let mut profiles = Vec::new();
    if let Ok(entries) = fs::read_dir(profiles_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map_or(false, |e| e == "json") {
                if let Ok(content) = fs::read_to_string(&path) {
                    // Strip UTF-8 BOM — Windows tools (PowerShell Out-File, some editors) add it.
                    let content = content.strip_prefix('\u{FEFF}').unwrap_or(&content);
                    if let Ok(mut p) = serde_json::from_str::<FingerprintProfile>(content) {
                        // Derive the API level so the wizard can keep the
                        // system-image API in sync with the profile.
                        p.api_level = api_level(&p);
                        profiles.push(p);
                    }
                }
            }
        }
    }
    profiles
}

pub fn save_profile(profiles_dir: &PathBuf, profile: &FingerprintProfile) {
    fs::create_dir_all(profiles_dir).ok();
    let filename = format!("{}.json", profile.name.to_lowercase().replace(' ', "_"));
    let path = profiles_dir.join(filename);
    let content = serde_json::to_string_pretty(profile).unwrap();
    fs::write(path, content).ok();
}

pub fn delete_profile(profiles_dir: &PathBuf, name: &str) -> Result<(), String> {
    let filename = format!("{}.json", name.to_lowercase().replace(' ', "_"));
    let path = profiles_dir.join(filename);
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Failed to delete profile: {}", e))
    } else {
        Err(format!("Profile '{}' not found", name))
    }
}

/// Derived identity fields parsed from an Android build fingerprint
/// (`brand/product/device:release/id/incremental:type/tags`).
struct DerivedBuildProps {
    product_name: String,
    version_release: String,
    build_id: String,
    version_incremental: String,
    build_type: String,
    build_tags: String,
}

fn parse_fingerprint(fp: &str) -> Option<DerivedBuildProps> {
    let parts: Vec<&str> = fp.split('/').collect();
    if parts.len() != 6 {
        return None;
    }
    let device_release: Vec<&str> = parts[2].split(':').collect();
    let incremental_type: Vec<&str> = parts[4].split(':').collect();
    if device_release.len() < 2 || incremental_type.len() < 2 {
        return None;
    }
    Some(DerivedBuildProps {
        product_name: parts[1].to_string(),
        version_release: device_release[1].to_string(),
        build_id: parts[3].to_string(),
        version_incremental: incremental_type[0].to_string(),
        build_type: incremental_type[1].to_string(),
        build_tags: parts[5].to_string(),
    })
}

/// Build the full boot-time `ro.*` property list for build.prop persistence.
/// Identity props only — plus the emulator tells that ARE patchable:
/// `ro.build.product` (AVD default `emulator64_arm64`) is build.prop-level and
/// verified to persist across reboot. `ro.board.platform` (AVD leaves it empty)
/// does NOT stick via build.prop on ranchu images (property context), but the
/// same list feeds `apply_to_device`'s Magisk resetprop path, which sets it at
/// runtime. Neither selects the primary HAL variant, so changing them is safe.
/// NOTE: `ro.hardware` (AVD `ranchu`) is NOT included — it comes from the
/// kernel cmdline (`androidboot.hardware`) and cannot be overridden via
/// build.prop or `-qemu -append`; it needs a custom kernel/ramdisk.
pub fn boot_props(profile: &FingerprintProfile) -> Vec<(String, String)> {
    let mut props: Vec<(String, String)> = Vec::new();
    let mut push = |k: &str, v: &str| {
        if !v.is_empty() {
            props.push((k.to_string(), v.to_string()));
        }
    };

    push("ro.product.brand", &profile.brand);
    push("ro.product.model", &profile.model);
    push("ro.product.manufacturer", &profile.manufacturer);
    push("ro.product.device", &profile.device);
    push("ro.build.fingerprint", &profile.fingerprint);
    push("ro.build.product", &profile.device);
    // AVD leaves ro.board.platform empty (a tell); real devices always set it.
    // Use the manufacturer (matches the reference emulator's runtime value).
    push("ro.board.platform", &profile.manufacturer);

    if let Some(d) = parse_fingerprint(&profile.fingerprint) {
        push("ro.product.name", &d.product_name);
        push("ro.build.version.release", &d.version_release);
        push("ro.build.version.release_or_codename", &d.version_release);
        push("ro.build.id", &d.build_id);
        push("ro.build.version.incremental", &d.version_incremental);
        push("ro.build.type", &d.build_type);
        push("ro.build.tags", &d.build_tags);
    }

    props
}

/// Map the fingerprint's Android release to its API level (Android 10..15 → 29..35).
/// Used to keep the system image's API level consistent with the spoofed
/// fingerprint — a mismatch between SDK_INT and the fingerprint release is a
/// detection signal, so the image is chosen to match the profile.
pub fn api_level(profile: &FingerprintProfile) -> Option<u8> {
    let release = parse_fingerprint(&profile.fingerprint)?.version_release;
    match release.as_str() {
        "10" => Some(29),
        "11" => Some(30),
        "12" => Some(31),
        "12L" => Some(32),
        "13" => Some(33),
        "14" => Some(34),
        "15" => Some(35),
        "16" => Some(36),
        _ => None,
    }
}

/// Persist the full spoofed identity into /system/build.prop so it is present
/// from first boot on every subsequent launch (no runtime resetprop needed).
/// Requires a writable /system (`-writable-system` + `adb root` + `adb remount`).
/// Returns the number of properties written.
pub fn patch_build_prop_identity(
    sdk_path: &PathBuf,
    serial: &str,
    profile: &FingerprintProfile,
) -> Result<usize, String> {
    let props = boot_props(profile);
    let raw = adb_bridge::shell(sdk_path, serial, "cat /system/build.prop")?;
    let content = raw.replace("\r\n", "\n").replace("\r", "\n");

    let mut new_lines: Vec<String> = Vec::new();
    let mut handled: Vec<String> = Vec::new();
    let mut patched = 0usize;

    for line in content.lines() {
        let trimmed = line.trim();
        let mut replaced = false;
        for (key, value) in &props {
            if trimmed.starts_with(&format!("{}=", key)) {
                new_lines.push(format!("{}={}", key, value));
                handled.push(key.clone());
                patched += 1;
                replaced = true;
                break;
            }
        }
        if !replaced {
            new_lines.push(line.to_string());
        }
    }

    // Append any identity props not already present in build.prop.
    for (key, value) in &props {
        if !handled.contains(key) {
            new_lines.push(format!("{}={}", key, value));
            patched += 1;
        }
    }

    let new_content = new_lines.join("\n");
    let adb = sdk::get_adb_path(sdk_path);
    let tmp_local = std::env::temp_dir().join(format!(
        "laiyu_build_{}.prop",
        serial.replace([':', '/', '\\'], "_")
    ));
    std::fs::write(&tmp_local, new_content.as_bytes()).map_err(|e| e.to_string())?;
    sdk::new_command(&adb)
        .args(["-s", serial, "push", &tmp_local.to_string_lossy(), "/sdcard/build.prop"])
        .output()
        .map_err(|e| e.to_string())?;
    adb_bridge::shell(
        sdk_path,
        serial,
        "cp /sdcard/build.prop /system/build.prop && chmod 644 /system/build.prop && rm /sdcard/build.prop",
    )?;
    let _ = std::fs::remove_file(&tmp_local);
    Ok(patched)
}

/// Root + remount + persist identity to build.prop (best-effort wrapper).
pub fn persist_identity(
    sdk_path: &PathBuf,
    serial: &str,
    profile: &FingerprintProfile,
) -> Result<usize, String> {
    // `adb shell root` is a no-op — use the top-level `adb root` command.
    let _ = adb_bridge::adb_root(sdk_path, serial);
    let _ = sdk::new_command(&sdk::get_adb_path(sdk_path))
        .args(["-s", serial, "remount"])
        .output();
    let writable = adb_bridge::shell(sdk_path, serial, "test -w /system && echo 1 || echo 0")
        .map(|o| o.trim() == "1")
        .unwrap_or(false);
    if !writable {
        return Err("system not writable (adb remount failed)".into());
    }
    patch_build_prop_identity(sdk_path, serial, profile)
}

/// Apply mutable identity properties to a running device (requires root).
/// ro.product.* properties are immutable (from system image) — NOT applied.
/// Returns a per-field summary: which props applied and which failed.
pub fn apply_to_device(
    sdk_path: &PathBuf,
    serial: &str,
    profile: &FingerprintProfile,
) -> Result<String, String> {
    // Restart adbd as root via `adb root` (google_apis images only).
    // NOTE: `adb shell root` is a no-op — it must be the top-level `adb root`.
    // Magisk `su` is the fallback for Play Store images where `adb root` is refused.
    let adb_root_ok = match adb_bridge::adb_root(sdk_path, serial) {
        Ok(restarted) => {
            if restarted {
                std::thread::sleep(std::time::Duration::from_millis(800));
            }
            true
        }
        Err(_) => false,
    };
    let use_magisk = !adb_root_ok && adb_bridge::has_magisk(sdk_path, serial);
    if !adb_root_ok && !use_magisk {
        return Err(format!(
            "无法设置设备身份：此镜像不支持 adb root（Play Store 镜像会拒绝），且未检测到 Magisk。\n{}",
            crate::magisk_root::ROOT_GUIDANCE
        ));
    }

    // (label, prop, value) — only non-empty fields are attempted
    let mut attempts: Vec<(&str, String, String)> = Vec::new();
    let mut push = |label: &'static str, prop: &str, value: &str| {
        if !value.is_empty() {
            attempts.push((label, prop.to_string(), value.to_string()));
        }
    };

    // Mutable identity props (plain setprop; reset on reboot)
    push("IMEI", "persist.radio.imei", &profile.imei);
    push("IMEI2", "persist.radio.imei2", &profile.imei2);
    push("MEID", "persist.radio.meid", &profile.meid);
    push("Phone number", "gsm.sim.phone_number", &profile.phone_number);
    push("Operator numeric", "gsm.sim.operator.numeric", &profile.sim_operator);
    push("Operator numeric (global)", "gsm.operator.numeric", &profile.sim_operator);
    push("Operator name", "gsm.sim.operator.alpha", &profile.sim_operator_name);
    push("Operator name (global)", "gsm.operator.alpha", &profile.sim_operator_name);
    push("SIM country", "gsm.sim.operator.iso-country", &profile.sim_country);
    push("Operator country", "gsm.operator.iso-country", &profile.sim_country);
    push("SIM serial", "gsm.sim.serial", &profile.sim_serial);

    // Full ro.* identity — derived from the fingerprint via boot_props().
    // Immutable on stock images; Magisk resetprop overrides them in memory.
    if use_magisk {
        for (prop, value) in boot_props(profile) {
            attempts.push(("Identity", prop, value));
        }
    }

    let mut applied = 0usize;
    let mut failed: Vec<String> = Vec::new();
    for (label, prop, value) in &attempts {
        let result = if use_magisk {
            adb_bridge::magisk_resetprop(sdk_path, serial, prop, value)
        } else {
            adb_bridge::setprop(sdk_path, serial, prop, value)
        };
        match result {
            Ok(()) => applied += 1,
            Err(e) => failed.push(format!("{}: {}", label, e)),
        }
    }

    // Persist the identity into /system/build.prop so it survives reboot (best-effort).
    let persist_note = match persist_identity(sdk_path, serial, profile) {
        Ok(n) => format!("; persisted {} props to build.prop", n),
        Err(_) => String::new(),
    };

    if applied == 0 && !failed.is_empty() {
        return Err(format!("Identity apply failed: {}", failed.join("; ")));
    }

    // Restart the radio so the telephony stack re-queries the modem
    // instead of keeping a cached Unknown IMEI.
    let restart_note = match adb_bridge::restart_radio(sdk_path, serial, use_magisk) {
        Ok(()) => String::new(),
        Err(e) => format!(" (radio restart failed: {})", e),
    };

    // beta.140: force-stop Settings so About phone re-reads through
    // the (possibly re-published) telephony binder instead of a
    // cached proxy / cached IMEI. Best-effort.
    let _ = adb_bridge::shell(
        sdk_path,
        serial,
        "am force-stop com.android.settings",
    );

    if failed.is_empty() {
        Ok(format!("Applied {} identity properties{}{}", applied, persist_note, restart_note))
    } else {
        Ok(format!(
            "Applied {}/{} identity properties{}{}. Failed: {}",
            applied,
            applied + failed.len(),
            persist_note,
            restart_note,
            failed.join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn test_profile(release: &str) -> FingerprintProfile {
        FingerprintProfile {
            name: "Test Phone".to_string(),
            brand: "test".to_string(),
            model: "T1".to_string(),
            manufacturer: "test".to_string(),
            device: "t1".to_string(),
            fingerprint: format!("test/t1/t1:{}//T1:user/release-keys", release),
            dpi: 420,
            resolution_w: 1080,
            resolution_h: 2400,
            imei: String::new(),
            imei2: String::new(),
            meid: String::new(),
            phone_number: String::new(),
            sim_operator: String::new(),
            sim_operator_name: String::new(),
            sim_country: String::new(),
            sim_serial: String::new(),
            api_level: None,
        }
    }

    #[test]
    fn api_level_maps_fingerprint_release() {
        assert_eq!(api_level(&test_profile("14")), Some(34));
        assert_eq!(api_level(&test_profile("15")), Some(35));
        assert_eq!(api_level(&test_profile("13")), Some(33));
        assert_eq!(api_level(&test_profile("99")), None);
    }

    #[test]
    fn list_profiles_derives_api_level() {
        // Regression test for the "Package path is not valid" create failure:
        // the wizard needs the profile's API level to keep the step-1 image
        // dropdowns in sync with the API the backend will use at create time.
        let dir = std::env::temp_dir().join("enmulator_test_profiles_api_level");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let profile = test_profile("14");
        let json = serde_json::to_string(&profile).unwrap();
        fs::write(dir.join("test_phone.json"), json).unwrap();

        let profiles = list_profiles(&dir);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "Test Phone");
        assert_eq!(profiles[0].api_level, Some(34));
    }
}
