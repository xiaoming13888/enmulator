use crate::sdk;
use crate::paths;
use std::path::PathBuf;

pub fn shell(sdk_path: &PathBuf, serial: &str, cmd: &str) -> Result<String, String> {
    let (ok, combined) = shell_full(sdk_path, serial, cmd)?;
    if ok {
        Ok(combined)
    } else {
        Err(combined)
    }
}

/// Run a guest shell command and return (exit_ok, stdout+stderr).
///
/// beta.150: the old shell() returned only stderr on failure, but
/// guest scripts print their FAIL reason to stdout and exit 1, so
/// the reason was discarded and the user saw a blank failure.
/// Callers that run scripts must use this and surface `combined`.
pub fn shell_full(
    sdk_path: &PathBuf,
    serial: &str,
    cmd: &str,
) -> Result<(bool, String), String> {
    let adb = sdk::get_adb_path(sdk_path);
    let output = sdk::new_command(&adb)
        .args(["-s", serial, "shell", cmd])
        .output()
        .map_err(|e| format!("ADB error: {}", e))?;
    let mut combined = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !stderr.trim().is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    Ok((output.status.success(), combined))
}

/// `adb remount`: set up the overlayfs writable-system overlay.
/// Must run host-side after `adb root`; running a guest `remount`
/// from a Magisk su shell mounts the overlay only inside su's mount
/// namespace (or fails silently), so writes never reach the system
/// the phone boots. Returns (exit_ok, combined output) — the output
/// matters: first run may only disable verity and ask for a reboot.
pub fn adb_remount(sdk_path: &PathBuf, serial: &str) -> Result<(bool, String), String> {
    let adb = sdk::get_adb_path(sdk_path);
    let output = sdk::new_command(&adb)
        .args(["-s", serial, "remount"])
        .output()
        .map_err(|e| format!("ADB error: {}", e))?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.success(), combined))
}

/// `adb unroot`: restore adbd to the shell user (best effort).
pub fn adb_unroot(sdk_path: &PathBuf, serial: &str) {
    let adb = sdk::get_adb_path(sdk_path);
    let _ = sdk::new_command(&adb)
        .args(["-s", serial, "unroot"])
        .output();
}

/// `adb reboot`: guest reboot inside the same emulator process.
/// beta.151 verity loop root cause: disable-verity state lives
/// in the writable-system/vbmeta copy the emulator holds for
/// this session; a cold stop/start (per-phone 重启) discards it,
/// so every cold boot demanded disable-verity + reboot again.
/// A guest reboot keeps the same emulator process (and serial,
/// port, proxy, patched ramdisk), so the verity-off state and
/// the remount overlay survive into the next boot.
pub fn adb_reboot(sdk_path: &PathBuf, serial: &str) -> Result<String, String> {
    let adb = sdk::get_adb_path(sdk_path);
    let output = sdk::new_command(&adb)
        .args(["-s", serial, "reboot"])
        .output()
        .map_err(|e| format!("ADB error: {}", e))?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        Ok(combined)
    } else {
        Err(combined)
    }
}

/// `adb devices` output, for connection-failure diagnostics.
pub fn devices(sdk_path: &PathBuf) -> String {
    let adb = sdk::get_adb_path(sdk_path);
    match sdk::new_command(&adb).arg("devices").output() {
        Ok(o) => format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
        Err(e) => format!("adb devices 失败：{}", e),
    }
}

/// Poll until the guest shell answers again (adbd restarts on
/// root/unroot). True when it answered within the budget.
pub fn wait_ready(sdk_path: &PathBuf, serial: &str, timeout_secs: u64) -> bool {
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if let Ok(out) = shell(sdk_path, serial, "echo laiyu-ready") {
            if out.contains("laiyu-ready") {
                return true;
            }
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Restart adbd as root via the top-level `adb root` command.
///
/// NOTE: `adb shell root` does NOT do this — it runs a command named `root`
/// inside the device shell, which does not exist, so it silently fails.
/// The correct call is `adb -s <serial> root` (no `shell`).
/// Returns Ok(true) if adbd restarted as root, Ok(false) if already root.
/// Err if adb root is refused (Play Store / production image) or fails.
pub fn adb_root(sdk_path: &PathBuf, serial: &str) -> Result<bool, String> {
    let adb = sdk::get_adb_path(sdk_path);
    let output = sdk::new_command(&adb)
        .args(["-s", serial, "root"])
        .output()
        .map_err(|e| format!("ADB error: {}", e))?;
    let out = String::from_utf8_lossy(&output.stdout).to_lowercase();
    let err = String::from_utf8_lossy(&output.stderr).to_lowercase();
    let combined = format!("{}{}", out, err);
    if combined.contains("already running as root") {
        Ok(false)
    } else if combined.contains("restarting adbd as root") || output.status.success() {
        Ok(true)
    } else if combined.contains("cannot run as root")
        || combined.contains("production build")
        || combined.contains("not allowed")
    {
        Err("adb root refused (Play Store / production image)".into())
    } else {
        Err(format!("adb root failed: {}", combined.trim()))
    }
}

pub fn setprop(sdk_path: &PathBuf, serial: &str, key: &str, value: &str) -> Result<(), String> {
    let escaped = value.replace('\'', "'\\''");
    shell(sdk_path, serial, &format!("setprop {} '{}'", key, escaped)).map(|_| ())
}

/// Read a system property (empty string when unset).
pub fn getprop(sdk_path: &PathBuf, serial: &str, key: &str) -> Result<String, String> {
    shell(sdk_path, serial, &format!("getprop {}", key))
        .map(|o| o.trim().to_string())
}

/// The init service name of the radio daemon on this device.
/// Android 15 gphone images use `vendor.ril-daemon` (AOSP rild.rc);
/// the pre-Treble name `ril-daemon` does not exist there, so stopping
/// it silently does nothing (beta.128 bug). Probe both, prefer vendor.
fn radio_service_name(sdk_path: &PathBuf, serial: &str) -> Option<&'static str> {
    for name in ["vendor.ril-daemon", "ril-daemon"] {
        if let Ok(state) = getprop(sdk_path, serial, &format!("init.svc.{}", name)) {
            if !state.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

fn wait_service_state(
    sdk_path: &PathBuf,
    serial: &str,
    service: &str,
    want: &str,
    timeout_secs: u64,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        let state = getprop(sdk_path, serial, &format!("init.svc.{}", service))
            .unwrap_or_default();
        if state == want {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "radio service {} did not reach state {} (now: {})",
                service,
                want,
                if state.is_empty() { "<missing>" } else { &state }
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

/// Restart the radio daemon so the telephony stack re-queries the modem
/// (device identity is cached by the phone process; a radio restart
/// makes it ask again). Stop and start are separate, checked steps and
/// the init service state is polled — failures are returned, never
/// swallowed. Note the stock modem simulator hardcodes its IMEI, so
/// this makes Settings show that fixed IMEI instead of Unknown; it
/// cannot make a custom persist.radio.imei appear.
pub fn restart_radio(sdk_path: &PathBuf, serial: &str, use_magisk: bool) -> Result<(), String> {
    let service = radio_service_name(sdk_path, serial).ok_or_else(|| {
        "找不到 radio 服务（vendor.ril-daemon / ril-daemon 均不存在），无法重启 radio".to_string()
    })?;
    let run = |cmd: &str| -> Result<String, String> {
        if use_magisk {
            su_shell(sdk_path, serial, cmd)
        } else {
            shell(sdk_path, serial, cmd)
        }
    };
    run(&format!("stop {}", service))
        .map_err(|e| format!("stop {} failed: {}", service, e))?;
    wait_service_state(sdk_path, serial, service, "stopped", 5)?;
    run(&format!("start {}", service))
        .map_err(|e| format!("start {} failed: {}", service, e))?;
    wait_service_state(sdk_path, serial, service, "running", 10)?;
    Ok(())
}

/// Parse the IMEI out of `service call iphonesubinfo 1` Parcel output.
/// The reply parcel carries the string as UTF-16, which the dump shows
/// in quoted segments with '.' between characters, e.g.
/// `'........8.6.7.4.0.0.0.2.2.0.4.7.1.9.9'`. Only quoted segments are
/// scanned so hex words cannot leak digits into the result.
pub fn parse_iphonesubinfo_imei(output: &str) -> Option<String> {
    let mut digits = String::new();
    let mut in_quotes = false;
    for ch in output.chars() {
        match ch {
            '\'' => in_quotes = !in_quotes,
            c if in_quotes && c.is_ascii_digit() => digits.push(c),
            _ => {}
        }
    }
    // Find a 15-digit run (IMEI); the parcel may also carry a length
    // prefix digit run before it, so take the last 15 when longer.
    if digits.len() >= 15 {
        Some(digits[digits.len() - 15..].to_string())
    } else {
        None
    }
}

/// Best-effort read of the IMEI the telephony stack currently reports
/// (what Settings shows). None when it cannot be read.
pub fn telephony_imei(sdk_path: &PathBuf, serial: &str) -> Option<String> {
    let out = shell(sdk_path, serial, "service call iphonesubinfo 1").ok()?;
    parse_iphonesubinfo_imei(&out)
}

/// Returns true if Magisk (with `su`) is available on the device.
/// When Magisk is installed, `su -c 'magisk -v'` prints a version string.
pub fn has_magisk(sdk_path: &PathBuf, serial: &str) -> bool {
    shell(sdk_path, serial, "su -c 'magisk -v'")
        .map(|o| o.trim().chars().any(|c| c.is_ascii_digit()))
        .unwrap_or(false)
}

/// Set a property via Magisk `resetprop` — works on any system image,
/// including read-only `ro.*` props that plain `setprop` cannot touch.
pub fn magisk_resetprop(sdk_path: &PathBuf, serial: &str, key: &str, value: &str) -> Result<(), String> {
    let v = value.replace('"', "\\\"");
    // `-p` also writes the persistent property store (/data/property),
    // without which persist.* values may not survive a reboot.
    let persist = if key.starts_with("persist.") { "-p " } else { "" };
    shell(sdk_path, serial, &format!("su -c 'magisk resetprop {}{} \"{}\"'", persist, key, v)).map(|_| ())
}

/// Run a Magisk denylist CLI command (`enable`, `disable`, `add PKG [PROC]`, `ls`, `rm`).
pub fn magisk_denylist(sdk_path: &PathBuf, serial: &str, args: &str) -> Result<String, String> {
    su_shell(sdk_path, serial, &format!("magisk --denylist {}", args))
}

/// Enable Zygisk in the Magisk database (DenyList enforcement is Zygisk-based
/// and does nothing without it). Writes the SQL to a temp script on-device to
/// avoid nested shell quoting issues with the SQL single quotes.
pub fn magisk_enable_zygisk(sdk_path: &PathBuf, serial: &str) -> Result<(), String> {
    let script = "magisk --sqlite \"INSERT OR REPLACE INTO settings (key,value) VALUES ('zygisk',1)\"";
    let local = std::env::temp_dir().join("laiyu_zygisk.sh");
    std::fs::write(&local, script).map_err(|e| e.to_string())?;
    let push_res = push(sdk_path, serial, &local.to_string_lossy(), "/data/local/tmp/laiyu_zygisk.sh");
    let _ = std::fs::remove_file(&local);
    push_res?;
    su_shell(sdk_path, serial, "sh /data/local/tmp/laiyu_zygisk.sh").map(|_| ())
}

/// Install a Magisk module from a zip already pushed to the device.
pub fn magisk_install_module(sdk_path: &PathBuf, serial: &str, remote_zip: &str) -> Result<String, String> {
    su_shell(sdk_path, serial, &format!("magisk --install-module {}", remote_zip))
}

/// Run a command as root via Magisk `su`.
pub fn su_shell(sdk_path: &PathBuf, serial: &str, cmd: &str) -> Result<String, String> {
    let escaped = cmd.replace('\'', "'\\''");
    shell(sdk_path, serial, &format!("su -c '{}'", escaped))
}

/// Run a command as root via Magisk `su -mm` (mount-master: the
/// global mount namespace init uses). Plain `su -c` may run in a
/// private mount namespace where overlay mounts and system writes
/// are invisible to the booted system. Returns (exit_ok, combined).
pub fn su_shell_mm(
    sdk_path: &PathBuf,
    serial: &str,
    cmd: &str,
) -> Result<(bool, String), String> {
    let escaped = cmd.replace('\'', "'\\''");
    shell_full(sdk_path, serial, &format!("su -mm -c '{}'", escaped))
}

pub fn install_apk(sdk_path: &PathBuf, serial: &str, apk_path: &str) -> Result<String, String> {
    let adb = sdk::get_adb_path(sdk_path);
    let output = sdk::new_command(&adb)
        .args(["-s", serial, "install", "-r", apk_path])
        .output()
        .map_err(|e| format!("ADB error: {}", e))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

pub fn push(sdk_path: &PathBuf, serial: &str, local: &str, remote: &str) -> Result<(), String> {
    let adb = sdk::get_adb_path(sdk_path);
    let output = sdk::new_command(&adb)
        .args(["-s", serial, "push", local, remote])
        .output()
        .map_err(|e| format!("ADB error: {}", e))?;
    if output.status.success() {
        Ok(())
    } else {
        // adb push reports some failures on stdout; keep both.
        Err(format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .trim()
        .to_string())
    }
}

/// Capture a PNG screenshot from the device into a local file.
pub fn screenshot(sdk_path: &PathBuf, serial: &str, local_path: &str) -> Result<(), String> {
    let adb = sdk::get_adb_path(sdk_path);
    let output = sdk::new_command(&adb)
        .args(["-s", serial, "exec-out", "screencap", "-p"])
        .output()
        .map_err(|e| format!("ADB error: {}", e))?;
    if output.status.success() {
        std::fs::write(local_path, &output.stdout).map_err(|e| e.to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

/// Configure Magisk root hiding end-to-end: enable Zygisk, enable DenyList,
/// hide root from Google Play Services / Play Store / GSF + the given packages,
/// and install NoHello (Zygisk trace hiding). A reboot is required afterward.
pub fn hide_root_core(sdk_path: &PathBuf, serial: &str, packages: &[String]) -> Result<String, String> {
    if !has_magisk(sdk_path, serial) {
        return Err("Magisk not detected — root with Magisk first".into());
    }
    magisk_enable_zygisk(sdk_path, serial)?;
    magisk_denylist(sdk_path, serial, "enable")?;

    let mut targets: Vec<(String, String)> = vec![
        ("com.google.android.gms".to_string(), "com.google.android.gms.unstable".to_string()),
        ("com.google.android.gms".to_string(), "com.google.android.gms".to_string()),
        ("com.android.vending".to_string(), "com.android.vending".to_string()),
        ("com.google.android.gsf".to_string(), "com.google.android.gsf".to_string()),
    ];
    for p in packages {
        let p = p.trim();
        if !p.is_empty() {
            targets.push((p.to_string(), p.to_string()));
        }
    }

    let mut added = 0usize;
    for (pkg, proc) in &targets {
        if magisk_denylist(sdk_path, serial, &format!("add {} {}", pkg, proc)).is_ok() {
            added += 1;
        }
    }

    // NoHello (Zygisk trace hiding) — best-effort.
    let res_dir = paths::resource_dir();
    let exe_dir = std::env::current_exe()
        .unwrap_or_default()
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();
    let mut candidates: Vec<PathBuf> = vec![
        PathBuf::from("../src-tauri/NoHello.zip"),
        PathBuf::from("src-tauri/NoHello.zip"),
        exe_dir.join("NoHello.zip"),
    ];
    if let Some(ref rd) = res_dir {
        candidates.push(rd.join("NoHello.zip"));
    }
    let nohello_note = match candidates.iter().find(|p| p.exists()) {
        Some(zip) => {
            let remote = "/data/local/tmp/NoHello.zip";
            match push(sdk_path, serial, &zip.to_string_lossy(), remote)
                .and_then(|_| magisk_install_module(sdk_path, serial, remote))
            {
                Ok(_) => "NoHello installed (hides Zygisk traces).".to_string(),
                Err(e) => format!("NoHello install failed: {}", e),
            }
        }
        None => "NoHello.zip not bundled — plain DenyList only.".to_string(),
    };

    let ls = magisk_denylist(sdk_path, serial, "ls").unwrap_or_default();
    Ok(format!(
        "Root hiding configured — {} denylist targets (Zygisk enabled). {}\n\
         ⚠️  REBOOT required: Zygisk + DenyList + NoHello take effect on next boot.\n\n{}",
        added,
        nohello_note,
        ls
    ))
}

pub fn pull(sdk_path: &PathBuf, serial: &str, remote: &str, local: &str) -> Result<(), String> {
    let adb = sdk::get_adb_path(sdk_path);
    let output = sdk::new_command(&adb)
        .args(["-s", serial, "pull", remote, local])
        .output()
        .map_err(|e| format!("ADB error: {}", e))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_iphonesubinfo_imei_extracts_utf16_digits() {
        let out = "Result: Parcel(00000000 0000000f 00380036 00370034 00300030 00300032 \
                   00320030 00340037 00310039 00390000 '........8.6.7.4.0.0.0.2.2.0.4.7.1.9.9.')\n";
        assert_eq!(
            parse_iphonesubinfo_imei(out).as_deref(),
            Some("867400022047199")
        );
    }

    #[test]
    fn parse_iphonesubinfo_imei_none_when_empty() {
        assert_eq!(parse_iphonesubinfo_imei("Result: Parcel(00000000 00000000 '........')"), None);
        assert_eq!(parse_iphonesubinfo_imei(""), None);
    }
}
