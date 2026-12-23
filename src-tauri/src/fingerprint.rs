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
    // Partition variants: init derives ro.product.model etc. from
    // the partition props (ro.product.product.model is
    // sdk_gphone64_x86_64 on google_apis), and apps read them
    // directly. beta.150: without these, About phone kept showing
    // sdk_gphone64_x86_64 for a Pixel 9 profile.
    for part in ["system", "product", "system_ext"] {
        push(&format!("ro.product.{}.brand", part), &profile.brand);
        push(&format!("ro.product.{}.model", part), &profile.model);
        push(
            &format!("ro.product.{}.manufacturer", part),
            &profile.manufacturer,
        );
        push(&format!("ro.product.{}.device", part), &profile.device);
    }
    // beta.151: vendor/odm model/brand/manufacturer only. Some
    // surfaces read those partition variants directly, but
    // .device/.name stay untouched — HAL matching reads them.
    for part in ["vendor", "odm"] {
        push(&format!("ro.product.{}.brand", part), &profile.brand);
        push(&format!("ro.product.{}.model", part), &profile.model);
        push(
            &format!("ro.product.{}.manufacturer", part),
            &profile.manufacturer,
        );
    }
    push("ro.build.fingerprint", &profile.fingerprint);
    push("ro.build.product", &profile.device);
    // AVD leaves ro.board.platform empty (a tell); real devices always set it.
    // Use the manufacturer (matches the reference emulator's runtime value).
    push("ro.board.platform", &profile.manufacturer);

    if let Some(d) = parse_fingerprint(&profile.fingerprint) {
        push("ro.product.name", &d.product_name);
        for part in ["system", "product", "system_ext"] {
            push(&format!("ro.product.{}.name", part), &d.product_name);
        }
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


/// Which root channels identity apply can use. beta.150 root cause
/// of "Model shows sdk_gphone64_x86_64": when adb root worked, the
/// old code never used Magisk resetprop, and plain setprop cannot
/// change read-only ro.product.* props — so the profile model was
/// never applied at runtime (build.prop persistence alone does not
/// beat the partition props init derives the model from). Mutable
/// props keep the proven adb-root path; ro.* identity always goes
/// through resetprop when Magisk is present.
#[derive(Debug, PartialEq, Eq)]
pub enum RootMode {
    AdbRootOnly,
    MagiskOnly,
    Both,
    None,
}

pub fn root_mode(adb_root_ok: bool, has_magisk: bool) -> RootMode {
    match (adb_root_ok, has_magisk) {
        (true, true) => RootMode::Both,
        (true, false) => RootMode::AdbRootOnly,
        (false, true) => RootMode::MagiskOnly,
        (false, false) => RootMode::None,
    }
}

/// Magisk module files that re-apply the ro.* identity at every
/// boot (Magisk loads system.prop via resetprop at post-fs-data),
/// so the model survives restart without re-applying identity.
/// Generated from the profile — never hardcoded to one phone.
pub fn identity_module_files(profile: &FingerprintProfile) -> (String, String) {
    let module_prop = "id=laiyu_identity\nname=Laiyu Identity\nversion=2\nversionCode=2\nauthor=Laiyu\ndescription=Profile ro.* identity props (model/brand/device) applied at boot\n".to_string();
    let mut system_prop = String::new();
    for (k, v) in boot_props(profile) {
        system_prop.push_str(&format!("{}={}\n", k, v));
    }
    (module_prop, system_prop)
}

/// Install/refresh the identity Magisk module on the guest.
fn install_identity_module(
    sdk_path: &PathBuf,
    serial: &str,
    profile: &FingerprintProfile,
) -> Result<(), String> {
    let (module_prop, system_prop) = identity_module_files(profile);
    let dir = std::env::temp_dir().join("laiyu-identity-module");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mp = dir.join("module.prop");
    let sp = dir.join("system.prop");
    std::fs::write(&mp, module_prop).map_err(|e| e.to_string())?;
    std::fs::write(&sp, system_prop).map_err(|e| e.to_string())?;
    let _ = adb_bridge::shell(sdk_path, serial, "mkdir -p /data/local/tmp/laiyu-identity");
    adb_bridge::push(sdk_path, serial, &mp.to_string_lossy(), "/data/local/tmp/laiyu-identity/module.prop")?;
    adb_bridge::push(sdk_path, serial, &sp.to_string_lossy(), "/data/local/tmp/laiyu-identity/system.prop")?;
    let (ok, out) = adb_bridge::su_shell_mm(
        sdk_path,
        serial,
        "mkdir -p /data/adb/modules/laiyu_identity && cp /data/local/tmp/laiyu-identity/module.prop /data/local/tmp/laiyu-identity/system.prop /data/adb/modules/laiyu_identity/ && chmod 644 /data/adb/modules/laiyu_identity/module.prop /data/adb/modules/laiyu_identity/system.prop && rm -f /data/adb/modules/laiyu_identity/disable /data/adb/modules/laiyu_identity/remove && echo LAIYU_IDENTITY_OK",
    )?;
    if ok && out.contains("LAIYU_IDENTITY_OK") {
        Ok(())
    } else {
        Err(format!("identity module install failed: {}", out.trim()))
    }
}

/// Which profile a manual identity apply should take its model
/// from: the profile selected in the UI wins, else the profile
/// already attached to the device. Empty names count as absent.
/// beta.151: the UI never sent the selection and the backend had
/// no model handling, so clicking 应用身份 applied IMEI/phone/SIM
/// but never the model.
pub fn resolve_profile_name(
    requested: Option<&str>,
    attached: Option<&str>,
) -> Option<String> {
    for candidate in [requested, attached] {
        if let Some(name) = candidate {
            let name = name.trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// has_magisk with retry. `adb root` restarts adbd; a single
/// has_magisk probe right after can miss Magisk while adbd is
/// still coming back, which silently emptied the ro.* identity
/// attempts. Wait for the shell, then probe up to 5 times.
pub fn has_magisk_retry(sdk_path: &PathBuf, serial: &str) -> bool {
    let _ = adb_bridge::wait_ready(sdk_path, serial, 10);
    for attempt in 0..5 {
        if adb_bridge::has_magisk(sdk_path, serial) {
            return true;
        }
        if attempt < 4 {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    false
}

/// Fix a stale sdk_gphone device name (plain settings write, no
/// root needed). Returns the note fragment, empty when unchanged.
fn fix_device_name(sdk_path: &PathBuf, serial: &str, profile: &FingerprintProfile) -> String {
    if profile.model.is_empty() {
        return String::new();
    }
    let current = adb_bridge::shell(sdk_path, serial, "settings get global device_name")
        .unwrap_or_default();
    let current = current.trim();
    if current.is_empty() || current == "null" || current.contains("sdk_gphone") {
        let escaped = profile.model.replace('\'', "'\\''");
        let _ = adb_bridge::shell(
            sdk_path,
            serial,
            &format!("settings put global device_name '{}'", escaped),
        );
        return format!("; device name set to {}", profile.model);
    }
    String::new()
}

fn model_readback(sdk_path: &PathBuf, serial: &str, key: &str) -> String {
    adb_bridge::shell(sdk_path, serial, &format!("getprop {}", key))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Apply the profile's ro.* model identity: resetprop every
/// boot_prop, install/refresh the laiyu_identity Magisk module
/// (system.prop is loaded at post-fs-data, before system_server
/// and Settings, so the model survives restart), fix a stale
/// sdk_gphone device name, force-stop Settings so About phone
/// re-reads Build.MODEL, and read the model props back.
/// Returns (applied, total, note); failures are named in the
/// note, never swallowed.
fn apply_model_identity_counted(
    sdk_path: &PathBuf,
    serial: &str,
    profile: &FingerprintProfile,
    magisk_known: Option<bool>,
) -> (usize, usize, String) {
    let expected = profile.model.clone();
    if expected.is_empty() {
        return (0, 0, "; Model 未更改：所选资料没有型号".to_string());
    }
    if !magisk_known.unwrap_or_else(|| has_magisk_retry(sdk_path, serial)) {
        let readback = model_readback(sdk_path, serial, "ro.product.model");
        return (
            0,
            0,
            format!(
                "; Model 未更改：重试后仍未检测到 Magisk，ro.* 型号无法修改（期望 {}，ro.product.model 回读 {}）{}",
                expected,
                if readback.is_empty() { "<空>" } else { &readback },
                fix_device_name(sdk_path, serial, profile)
            ),
        );
    }
    let props = boot_props(profile);
    let total = props.len();
    let mut applied = 0usize;
    let mut failed: Vec<String> = Vec::new();
    for (prop, value) in &props {
        match adb_bridge::magisk_resetprop(sdk_path, serial, prop, value) {
            Ok(()) => applied += 1,
            Err(e) => failed.push(format!("{}: {}", prop, e)),
        }
    }
    let mut note = format!("; 型号身份已写入 {}/{} 项", applied, total);
    match install_identity_module(sdk_path, serial, profile) {
        Ok(()) => note.push_str("; model identity module installed (survives restart)"),
        Err(e) => note.push_str(&format!("; identity module failed: {}", e)),
    }
    note.push_str(&fix_device_name(sdk_path, serial, profile));
    // Force-stop Settings so About phone re-reads Build.MODEL
    // instead of a cached value. Best-effort.
    let _ = adb_bridge::shell(sdk_path, serial, "am force-stop com.android.settings");
    // Read back what Settings will show; never claim success
    // from the write alone.
    let model = model_readback(sdk_path, serial, "ro.product.model");
    let product_model = model_readback(sdk_path, serial, "ro.product.product.model");
    note.push_str(&format!(
        "; Model 回读 ro.product.model={}，ro.product.product.model={}（期望 {}）",
        if model.is_empty() { "<空>" } else { &model },
        if product_model.is_empty() { "<空>" } else { &product_model },
        expected
    ));
    if model != expected {
        note.push_str("（resetprop 未生效，请把这一行截图发回）");
    }
    if !failed.is_empty() {
        note.push_str(&format!("; 型号属性失败: {}", failed.join("; ")));
    }
    (applied, total, note)
}

/// Model-identity apply for callers that only need the note
/// (manual 应用身份). See apply_model_identity_counted.
pub fn apply_model_identity(
    sdk_path: &PathBuf,
    serial: &str,
    profile: &FingerprintProfile,
) -> String {
    apply_model_identity_counted(sdk_path, serial, profile, None).2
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
    // beta.151: retry — adbd restart timing after adb root made a
    // single probe miss Magisk and silently skip the model.
    let has_magisk = has_magisk_retry(sdk_path, serial);
    let mode = root_mode(adb_root_ok, has_magisk);
    // Mutable props: proven adb-root setprop path when available.
    let use_magisk = mode == RootMode::MagiskOnly;
    if mode == RootMode::None {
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
    // Full ro.* model identity via resetprop + identity module +
    // readback (beta.150/151 — see apply_model_identity_counted).
    // Applied whenever Magisk is present, even when adb root also
    // works; without Magisk the note says the model cannot change.
    let (model_applied, _model_total, identity_note) =
        apply_model_identity_counted(sdk_path, serial, profile, Some(has_magisk));
    applied += model_applied;

    // Persist the identity into /system/build.prop so it survives reboot (best-effort).
    let persist_note = match persist_identity(sdk_path, serial, profile) {
        Ok(n) => format!("; persisted {} props to build.prop", n),
        // beta.150: never swallow this — a silent persist failure
        // looked exactly like "identity applied but model wrong".
        Err(e) => format!("; build.prop persist failed: {}", e),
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
        Ok(format!("Applied {} identity properties{}{}{}", applied, persist_note, identity_note, restart_note))
    } else {
        Ok(format!(
            "Applied {}/{} identity properties{}{}{}. Failed: {}",
            applied,
            applied + failed.len(),
            persist_note,
            identity_note,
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
    fn pixel9_profile() -> FingerprintProfile {
        FingerprintProfile {
            name: "Pixel 9".to_string(),
            brand: "google".to_string(),
            model: "Pixel 9".to_string(),
            manufacturer: "Google".to_string(),
            device: "tokay".to_string(),
            fingerprint: "google/tokay/tokay:15/AP3A.241005.015/12345678:user/release-keys".to_string(),
            dpi: 420,
            resolution_w: 1080,
            resolution_h: 2424,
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
    fn boot_props_carry_pixel9_model_and_partition_variants() {
        // Regression (beta.150): About phone showed
        // sdk_gphone64_x86_64 for a Pixel 9 profile.
        let props = boot_props(&pixel9_profile());
        let get = |k: &str| props.iter().find(|(p, _)| p == k).map(|(_, v)| v.as_str());
        assert_eq!(get("ro.product.model"), Some("Pixel 9"));
        assert_eq!(get("ro.product.brand"), Some("google"));
        assert_eq!(get("ro.product.manufacturer"), Some("Google"));
        assert_eq!(get("ro.product.device"), Some("tokay"));
        assert_eq!(get("ro.product.name"), Some("tokay"));
        for part in ["system", "product", "system_ext"] {
            assert_eq!(
                get(&format!("ro.product.{}.model", part)),
                Some("Pixel 9"),
                "missing partition model for {}",
                part
            );
            assert_eq!(get(&format!("ro.product.{}.device", part)), Some("tokay"));
            assert_eq!(get(&format!("ro.product.{}.name", part)), Some("tokay"));
        }
        // beta.151: vendor/odm carry model/brand/manufacturer
        // only — .device/.name stay for HAL matching.
        for part in ["vendor", "odm"] {
            assert_eq!(get(&format!("ro.product.{}.model", part)), Some("Pixel 9"));
            assert_eq!(get(&format!("ro.product.{}.brand", part)), Some("google"));
            assert_eq!(
                get(&format!("ro.product.{}.manufacturer", part)),
                Some("Google")
            );
            assert_eq!(get(&format!("ro.product.{}.device", part)), None);
            assert_eq!(get(&format!("ro.product.{}.name", part)), None);
        }
        assert!(props.iter().all(|(_, v)| !v.is_empty()));
    }

    #[test]
    fn resolve_profile_name_prefers_selection_then_attached() {
        // beta.151 regression: manual 应用身份 must take the model
        // from the UI-selected profile, else the attached one.
        assert_eq!(
            resolve_profile_name(Some("Pixel 9"), Some("Other")),
            Some("Pixel 9".to_string())
        );
        assert_eq!(
            resolve_profile_name(None, Some("Pixel 9")),
            Some("Pixel 9".to_string())
        );
        assert_eq!(
            resolve_profile_name(Some(""), Some("Pixel 9")),
            Some("Pixel 9".to_string())
        );
        assert_eq!(resolve_profile_name(None, None), None);
        assert_eq!(resolve_profile_name(Some("  "), Some("")), None);
    }

    #[test]
    fn root_mode_matrix() {
        // Both channels present (Delta_Station) must still use
        // resetprop for ro.* identity — adb root alone cannot
        // change ro.product.model.
        assert_eq!(root_mode(true, true), RootMode::Both);
        assert_eq!(root_mode(true, false), RootMode::AdbRootOnly);
        assert_eq!(root_mode(false, true), RootMode::MagiskOnly);
        assert_eq!(root_mode(false, false), RootMode::None);
    }

    #[test]
    fn identity_module_files_carry_model() {
        let (module_prop, system_prop) = identity_module_files(&pixel9_profile());
        assert!(module_prop.contains("id=laiyu_identity"));
        assert!(module_prop.contains("versionCode=2\n"));
        assert!(system_prop.contains("ro.product.model=Pixel 9\n"));
        assert!(system_prop.contains("ro.product.product.model=Pixel 9\n"));
        assert!(system_prop.contains("ro.product.vendor.model=Pixel 9\n"));
        assert!(system_prop.contains("ro.product.odm.model=Pixel 9\n"));
        assert!(!system_prop.contains("ro.product.vendor.device="));
        assert!(!system_prop.contains("ro.product.odm.device="));
        assert!(!system_prop.contains("sdk_gphone"));
    }
}
