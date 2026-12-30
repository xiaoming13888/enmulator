#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod sdk;
mod config;
mod device;
mod avd_manager;
mod emulator;
mod adb_bridge;
mod fingerprint;
mod extras;
mod api_server;
mod set_proxy;
mod bypass;
mod paths;
mod imei_module;
mod play_store;
mod magisk_root;

use config::Config;
use device::{Device, DeviceStore};
use emulator::EmulatorStore;
use extras::{LogcatStore, RecordingStore};
use fingerprint::FingerprintProfile;
use sdk::SystemImage;
use serde::Serialize;
use set_proxy::{ProxyConfig, ProxyStore};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

// ── File Explorer ──

#[derive(Debug, Clone, Serialize)]
struct FileEntry {
    name: String,
    is_dir: bool,
    size: u64,
    permissions: String,
}

/// Poll `sys.boot_completed` until the device reports boot completion (max ~90s).
/// Returns true if the device finished booting.
fn wait_for_boot(adb: &std::path::Path, serial: &str) -> bool {
    for _ in 0..45 {
        if let Ok(output) = sdk::new_command(adb)
            .args(["-s", serial, "shell", "getprop", "sys.boot_completed"])
            .output()
        {
            if String::from_utf8_lossy(&output.stdout).trim() == "1" {
                return true;
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    false
}

/// Devices whose post-boot identity re-apply thread is still
/// running. beta.151: Play install auto-restarts the phone and
/// must not race that thread (it runs adb root / remount /
/// resetprop itself); it waits for the flag to clear instead.
fn boot_identity_applying() -> &'static Mutex<std::collections::HashSet<String>> {
    static SET: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

struct BootIdentityGuard(String);

impl BootIdentityGuard {
    fn begin(id: &str) -> Self {
        boot_identity_applying()
            .lock()
            .unwrap()
            .insert(id.to_string());
        BootIdentityGuard(id.to_string())
    }
}

impl Drop for BootIdentityGuard {
    fn drop(&mut self) {
        boot_identity_applying().lock().unwrap().remove(&self.0);
    }
}

/// Wait until no post-boot identity re-apply is running for `id`.
/// True when clear (or never started), false on timeout.
fn wait_boot_identity_done(id: &str, timeout_secs: u64) -> bool {
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if !boot_identity_applying().lock().unwrap().contains(id) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// Poll sys.boot_completed=1 with a hard timeout (beta.151
/// Play auto-restart). False on timeout — caller names the stage.
fn wait_boot_completed(sdk_path: &PathBuf, serial: &str, timeout_secs: u64) -> bool {
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if let Ok(out) =
            adb_bridge::shell(sdk_path, serial, "getprop sys.boot_completed")
        {
            if out.trim() == "1" {
                return true;
            }
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}

/// Re-apply identity after a boot: profile path (model resetprop
/// + identity module + mutable props) or manual identity props,
/// plus identity.txt for the IMEI module companion. Shared by
/// the cold-start boot thread and Play install's guest-reboot
/// auto-restart (beta.151: a guest reboot does not run the boot
/// thread, and gsm.* props do not survive it on their own).
fn reapply_identity_after_boot(
    sdk: &PathBuf,
    serial: &str,
    profile: Option<&FingerprintProfile>,
    identity: Option<&crate::device::DeviceIdentity>,
) {
    if let Some(fp) = profile {
        let _ = fingerprint::apply_to_device(sdk, serial, fp);
        let _ = imei_module::write_identity_file(
            sdk,
            serial,
            Some(&fp.imei),
            Some(&fp.imei2),
            Some(&fp.meid),
            Some(&fp.phone_number),
            Some(&fp.sim_operator_name),
            Some(&fp.sim_serial),
        );
    } else if let Some(identity) = identity {
        let use_magisk = adb_bridge::has_magisk(sdk, serial);
        if !use_magisk {
            let _ = adb_bridge::adb_root(sdk, serial);
            std::thread::sleep(std::time::Duration::from_millis(800));
            let _ = adb_bridge::wait_ready(sdk, serial, 10);
        }
        for (key, value) in identity.to_props() {
            if use_magisk {
                let _ = adb_bridge::magisk_resetprop(sdk, serial, &key, &value);
            } else {
                let _ = adb_bridge::setprop(sdk, serial, &key, &value);
            }
        }
        let _ = imei_module::write_identity_file(
            sdk,
            serial,
            identity.imei.as_deref(),
            identity.imei2.as_deref(),
            identity.meid.as_deref(),
            identity.phone_number.as_deref(),
            identity.sim_operator_name.as_deref(),
            identity.sim_serial.as_deref(),
        );
        if let Err(e) = adb_bridge::restart_radio(sdk, serial, use_magisk) {
            eprintln!("identity re-apply: radio restart failed: {}", e);
        }
    }
}

// ── SDK ──
/// Host CPU architecture the app is running on ("x86_64" / "aarch64" / ...).
/// The create wizard uses it to prefer — and offer — only system-image ABIs
/// the local emulator can actually run, instead of defaulting to whatever
/// sorts first alphabetically (arm64-v8a on an x86_64 PC).
#[tauri::command]
fn get_host_arch() -> String {
    std::env::consts::ARCH.to_string()
}

#[tauri::command]
fn detect_sdk_cmd(config: tauri::State<Arc<Mutex<Config>>>) -> Result<String, String> {
    if let Some(ref path) = config.lock().unwrap().sdk_path {
        return Ok(path.clone());
    }
    sdk::detect_sdk()
        .map(|p| p.to_string_lossy().to_string())
        .ok_or("SDK not found".into())
}

#[tauri::command]
fn list_available_images_cmd(config: tauri::State<Arc<Mutex<Config>>>) -> Result<Vec<SystemImage>, String> {
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    sdk::check_sdk_tools(&sdk_path)?;
    sdk::list_available_images(&sdk_path)
}

#[tauri::command]
fn install_system_image_cmd(app: tauri::AppHandle, config: tauri::State<Arc<Mutex<Config>>>, package: String) -> Result<(), String> {
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    sdk::check_sdk_tools(&sdk_path)?;
    sdk::install_system_image(&app, &sdk_path, &package)
}

// ── Device CRUD ──
#[tauri::command]
fn list_devices(store: tauri::State<Arc<DeviceStore>>) -> Vec<Device> {
    store.list()
}

/// beta.171: set/clear a phone's remark (display alias only;
/// AVD name, data dir, port, snapshots untouched). Empty
/// remark clears it and the original name shows again.
#[tauri::command]
fn set_device_remark(
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
    remark: Option<String>,
) -> Result<Device, String> {
    if !store.set_remark(&id, remark.as_deref()) {
        return Err("未找到这台手机".into());
    }
    store.get(&id).ok_or_else(|| "未找到这台手机".to_string())
}

#[derive(Debug, Clone, Serialize)]
struct DiskFreeInfo {
    path: String,
    free_bytes: Option<u64>,
}

/// Target disk free space for the create wizard capacity selector.
#[tauri::command]
fn get_devices_disk_free(store: tauri::State<Arc<DeviceStore>>) -> DiskFreeInfo {
    DiskFreeInfo {
        path: store.devices_dir.to_string_lossy().to_string(),
        free_bytes: avd_manager::disk_free_bytes(&store.devices_dir),
    }
}

#[tauri::command]
fn create_device(
    store: tauri::State<Arc<DeviceStore>>,
    config: tauri::State<Arc<Mutex<Config>>>,
    name: String,
    api_level: u8,
    abi: String,
    tag: String,
    fingerprint_profile: Option<String>,
    hardware_keyboard: Option<bool>,
    data_partition_gb: Option<f64>,
) -> Result<Device, String> {
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    sdk::check_sdk_tools(&sdk_path)?;

    // Look up fingerprint profile for resolution/DPI + required API level.
    let (res_w, res_h, dpi, req_api) = if let Some(ref fp_name) = fingerprint_profile {
        let profiles = fingerprint::list_profiles(&paths::profiles_dir());
        match profiles.iter().find(|p| p.name == *fp_name) {
            Some(p) => (
                Some(p.resolution_w),
                Some(p.resolution_h),
                Some(p.dpi),
                fingerprint::api_level(p),
            ),
            None => (None, None, None, None),
        }
    } else {
        (None, None, None, None)
    };

    // Consistency: the fingerprint's release must match the system image's API
    // level (a mismatch between SDK_INT and the fingerprint release is a tell).
    // Auto-derive the API level from the profile when available.
    let api_level = req_api.unwrap_or(api_level);

    // The wizard's download step installs the package for the API the user
    // picked in step 1, but the create below uses the *profile-derived* API.
    // If the two differ and the derived image is not installed, avdmanager
    // fails with a cryptic "Package path is not valid" error even though the
    // picked image is installed. Fail early with a clear message instead.
    // (The image directory's package.xml is what avdmanager's package
    // lookup reads; without it the package is not registered.)
    let image_dir = sdk_path
        .join("system-images")
        .join(format!("android-{}", api_level))
        .join(&tag)
        .join(&abi);
    if !image_dir.join("package.xml").exists() {
        if let Some(ref fp_name) = fingerprint_profile {
            return Err(format!(
                "所选手机配置“{}”要求 API {}，但系统镜像 system-images;android-{};{};{} 未安装。请更换手机配置，或先安装该镜像。",
                fp_name, api_level, api_level, tag, abi
            ));
        }
        return Err(format!(
            "系统镜像 system-images;android-{};{};{} 未安装，请先安装该镜像。",
            api_level, tag, abi
        ));
    }

    let device_id = avd_manager::sanitize_id(&name);
    if device_id.is_empty() {
        return Err("Device name must contain at least one alphanumeric character".into());
    }
    // Reject if ID already taken
    if store.get(&device_id).is_some() {
        return Err(format!("A device with the name '{}' already exists", name));
    }

    let dev = avd_manager::create_avd(
        &sdk_path, &device_id, &name, api_level, &abi, &tag,
        fingerprint_profile, res_w, res_h, dpi,
        hardware_keyboard.unwrap_or(false),
        &store.devices_dir,
        data_partition_gb,
    )?;
    store.insert(dev.clone());
    Ok(dev)
}

#[tauri::command]
fn delete_device(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    emu_store: tauri::State<Arc<EmulatorStore>>,
    id: String,
) -> Result<(), String> {
    if let Some(dev) = store.get(&id) {
        if let Some(sdk_str) = config.lock().unwrap().sdk_path.clone() {
            let sdk_path = PathBuf::from(&sdk_str);
            // Stop emulator if still running
            if dev.status == "running" {
                emu_store.stop(&sdk_path, &dev.avd_name, dev.port);
            }
            set_proxy::stop_forwarder(&id);
            // Unregister from avdmanager to avoid orphaned .ini files
            let _ = avd_manager::delete_avd(&sdk_path, &dev.avd_name);
        }
    }
    store.remove(&id);
    Ok(())
}

#[tauri::command]
fn clone_device(
    store: tauri::State<Arc<DeviceStore>>,
    source_id: String,
    target_name: String,
) -> Result<Device, String> {
    let source = store.get(&source_id).ok_or("Source not found")?;
    let target_id = avd_manager::sanitize_id(&target_name);
    if target_id.is_empty() {
        return Err("Target name must contain at least one alphanumeric character".into());
    }
    if store.get(&target_id).is_some() {
        return Err(format!("A device named '{}' already exists", target_name));
    }
    let src_dir = store.devices_dir.join(&source_id);
    let dst_dir = store.devices_dir.join(&target_id);

    // Copy AVD directory
    fn copy_dir(src: &PathBuf, dst: &PathBuf) -> Result<(), String> {
        std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let dest = dst.join(entry.file_name());
            if entry.path().is_dir() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name != "snapshots" {
                    copy_dir(&entry.path(), &dest)?;
                }
            } else {
                std::fs::copy(entry.path(), &dest).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    copy_dir(&src_dir, &dst_dir)?;

    let new_avd_name = format!("laiyu_{}", target_id);
    // Register the cloned AVD with avdmanager so the emulator can find it by name
    avd_manager::register_avd_at_path(&new_avd_name, &dst_dir)?;

    let cloned = Device {
        id: target_id.clone(),
        display_name: target_name,
        remark: None,
        avd_name: new_avd_name,
        profile: source.profile.clone(),
        fingerprint_profile: source.fingerprint_profile.clone(),
        api_level: source.api_level,
        status: "stopped".to_string(),
        port: 0,
        root_enabled: false,
        adb_enabled: source.adb_enabled,
        writable_system: false,
        // copy_dir copied ramdisk-magisk.img when present; the
        // clone's own data is unverified, so pending + notice —
        // never silently verified, never silently dropped.
        magisk_root_enabled: false,
        magisk_root_state: if source.magisk_root_enabled
            || source.magisk_root_state == device::MAGISK_STATE_PENDING
        {
            device::MAGISK_STATE_PENDING.to_string()
        } else {
            device::MAGISK_STATE_NONE.to_string()
        },
        magisk_pending_reason: if source.magisk_root_enabled
            || source.magisk_root_state == device::MAGISK_STATE_PENDING
        {
            Some("克隆自已 Root 的手机，补丁文件已复制；请启动后点「继续验证 Magisk Root」确认。".to_string())
        } else {
            None
        },
        perf: source.perf.clone(),
        identity: source.identity.clone(),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    store.insert(cloned.clone());
    Ok(cloned)
}

/// This device's own Magisk-patched ramdisk, when Magisk Root is
/// enabled for it and the file exists. Passed as `-ramdisk` on
/// LaiyuPhone launches only; external launches boot stock (no root).
fn patched_ramdisk_for(store: &DeviceStore, dev: &Device) -> Option<PathBuf> {
    // Verified root, and pending verification (additional setup /
    // resume): both boot the patched ramdisk. Only the verified
    // state may claim "Magisk Root" in the UI.
    if !dev.magisk_root_enabled
        && dev.magisk_root_state != device::MAGISK_STATE_PENDING
    {
        return None;
    }
    let path = store
        .devices_dir
        .join(&dev.id)
        .join(magisk_root::PATCHED_RAMDISK_NAME);
    if path.exists() {
        Some(path)
    } else {
        None
    }
}

// ── Emulator lifecycle ──
#[tauri::command]
fn start_device(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    emu_store: tauri::State<Arc<EmulatorStore>>,
    proxy_store: tauri::State<Arc<ProxyStore>>,
    id: String,
    headless: bool,
) -> Result<u16, String> {
    start_device_inner(&config, &store, &emu_store, &proxy_store, id, headless)
}

fn start_device_inner(
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    emu_store: &Arc<EmulatorStore>,
    proxy_store: &Arc<ProxyStore>,
    id: String,
    headless: bool,
) -> Result<u16, String> {
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let dev = store.get(&id).ok_or("Device not found")?;

    if dev.status == "running" {
        return Err("Device is already running".into());
    }

    let profile = dev.fingerprint_profile.as_ref().and_then(|name| {
        fingerprint::list_profiles(&paths::profiles_dir())
            .into_iter()
            .find(|p| &p.name == name)
    });

    let ramdisk = patched_ramdisk_for(&store, &dev);
    let device_dir = store.devices_dir.join(&dev.id);
    // beta.167: sync config.ini perf (hw.gpu.mode/ramSize/cores)
    // with the launch args on every start, API 34 and 35 alike,
    // so a stale AVD config (gpu auto / low RAM from creation)
    // cannot make one phone laggier than another. Best-effort.
    let _ = avd_manager::write_perf_config(&device_dir, &dev.perf);
    let proxy_cfg_saved = proxy_store.get(&id);
    let launch_proxy =
        set_proxy::launch_proxy_url(&id, proxy_cfg_saved.as_ref(), Some(&device_dir));
    let device_dir_boot = device_dir.clone();
    let id_boot = id.clone();
    let opts = emulator::LaunchOptions {
        headless,
        ramdisk: ramdisk.as_ref(),
        http_proxy: launch_proxy.as_deref(),
        dns_server: set_proxy::launch_dns_server(&id),
        perf: dev.perf.clone(),
        device_dir: Some(device_dir),
    };
    let port = emu_store.start(&sdk_path, &dev.avd_name, &opts)?;
    store.update_port(&id, port);
    store.update_status(&id, "running");

    // Re-apply identity after boot. The proxy itself is applied via
    // the emulator -http-proxy launch argument (auth/SOCKS5 capable);
    // clear any guest global http_proxy left from a live toggle so
    // traffic is not proxied twice.
    let proxy_cfg = proxy_store.get(&id).filter(|p| p.enabled);
    let identity = dev.identity.clone();
    {
        // Always: animation scales off after boot (beta.132 perf).
        // Persist in guest settings; re-applied each start.
        // beta.151: flag the whole post-boot apply so Play
        // install's auto-restart resume waits instead of racing
        // this thread's adb root/remount/resetprop.
        let boot_guard = BootIdentityGuard::begin(&id);
        let sdk = sdk_path.clone();
        std::thread::spawn(move || {
            let _boot_guard = boot_guard;
            let serial = format!("emulator-{}", port);
            let adb = sdk::get_adb_path(&sdk);
            wait_for_boot(&adb, &serial);
            for cmd in emulator::animation_off_commands() {
                let _ = adb_bridge::shell(&sdk, &serial, cmd);
            }
            reapply_identity_after_boot(&sdk, &serial, profile.as_ref(), identity.as_ref());
            if proxy_cfg.is_some() {
                match apply_proxy_live(&sdk, &serial, None) {
                    Ok(_) => eprintln!("proxy: launch-arg proxy active, guest global cleared"),
                    Err(e) => eprintln!("proxy guest-global clear failed: {}", e),
                }
                // beta.158: -dns-server alone never moved the
                // guest resolver (0 queries in beta.157); force
                // Private DNS off + resolver -> 10.0.2.2 too.
                let guest = apply_guest_dns_live(&sdk, &serial, &id_boot, &device_dir_boot);
                eprintln!("proxy guest DNS: {}", guest);
            }
            // beta.159: Play sign-in black-screen fix on every
            // boot of a Play phone (WebView/renderer/keyguard/
            // PIN). Gated on the real store being installed so
            // non-Play phones are untouched.
            let vending = adb_bridge::shell(&sdk, &serial, "pm path com.android.vending")
                .unwrap_or_default();
            if play_store::classify_vending(&vending)
                == play_store::VendingState::Installed
            {
                let summary = apply_play_sign_in_fix(&sdk, &serial);
                eprintln!("[Play登录修复] 开机应用：{}", summary);
            }
        });
    }

    Ok(port)
}

#[tauri::command]
fn stop_device(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    emu_store: tauri::State<Arc<EmulatorStore>>,
    id: String,
) -> Result<(), String> {
    stop_device_inner(&config, &store, &emu_store, &id)
}

fn stop_device_inner(
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    emu_store: &Arc<EmulatorStore>,
    id: &str,
) -> Result<(), String> {
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let dev = store.get(id).ok_or("Device not found")?;
    emu_store.stop(&sdk_path, &dev.avd_name, dev.port);
    set_proxy::stop_forwarder(id);
    store.update_status(id, "stopped");
    Ok(())
}

/// beta.142: per-phone restart (user request). Stop then cold start
/// through the same start_device path, so patched ramdisk, proxy and
/// identity re-apply exactly as a manual stop/start would.
#[tauri::command]
fn restart_device(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    emu_store: tauri::State<Arc<EmulatorStore>>,
    proxy_store: tauri::State<Arc<ProxyStore>>,
    id: String,
    headless: bool,
) -> Result<u16, String> {
    restart_device_inner(&config, &store, &emu_store, &proxy_store, id, headless)
}

/// Stop then cold start; shared by the per-phone 重启 button and
/// Play install's automatic restart (beta.151).
fn restart_device_inner(
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    emu_store: &Arc<EmulatorStore>,
    proxy_store: &Arc<ProxyStore>,
    id: String,
    headless: bool,
) -> Result<u16, String> {
    // stop is a no-op success when already stopped.
    let _ = stop_device_inner(config, store, emu_store, &id);
    // Give the emulator process/adb a moment to release the port and
    // locks before relaunch (pre-start checks also clear stale locks).
    std::thread::sleep(std::time::Duration::from_secs(3));
    start_device_inner(config, store, emu_store, proxy_store, id, headless)
}

#[tauri::command]
fn check_device_alive(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<bool, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    Ok(EmulatorStore::is_alive(&sdk_path, dev.port))
}

#[tauri::command]
fn sync_device_statuses(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    emu_store: tauri::State<Arc<EmulatorStore>>,
    proxy_store: tauri::State<Arc<ProxyStore>>,
) -> Vec<Device> {
    let sdk_path = config
        .lock()
        .unwrap()
        .sdk_path
        .as_ref()
        .map(|path| PathBuf::from(path.as_str()));
    let running = sdk_path
        .as_ref()
        .map(EmulatorStore::discover_running)
        .unwrap_or_default();

    for device in store.list() {
        if let Some(port) = running.get(&device.avd_name) {
            store.sync_runtime_state(&device.id, true, *port);
            // beta.154 watchdog (5s sync): a running phone whose
            // forwarder died or still carries an old config gets
            // it hot-restarted on the launch port; a disabled
            // launch-arg phone gets a direct-mode forwarder.
            let device_dir = store.devices_dir.join(&device.id);
            watchdog_proxy(&config, &device, &proxy_store, &device_dir, *port, true);
        } else if emu_store.has_live_process(&device.avd_name) {
            // Keep a newly launched emulator marked as running while Android is
            // still booting and ADB has not registered its serial yet.
            store.sync_runtime_state(&device.id, true, device.port);
            // beta.154: watchdog here too — this branch previously
            // never recovered a dead forwarder.
            let device_dir = store.devices_dir.join(&device.id);
            watchdog_proxy(&config, &device, &proxy_store, &device_dir, device.port, false);
        } else {
            store.sync_runtime_state(&device.id, false, 0);
            // Stopped phone: its forwarder must not linger.
            set_proxy::stop_forwarder(&device.id);
        }
    }
    store.list()
}

// ── ADB ──
#[tauri::command]
fn adb_shell(config: tauri::State<Arc<Mutex<Config>>>, store: tauri::State<Arc<DeviceStore>>, id: String, cmd: String) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    adb_bridge::shell(&sdk_path, &serial, &cmd)
}

#[tauri::command]
fn install_apk(config: tauri::State<Arc<Mutex<Config>>>, store: tauri::State<Arc<DeviceStore>>, id: String, apk_path: String) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    adb_bridge::install_apk(&sdk_path, &serial, &apk_path)
}

// ── Proxy ──

/// beta.154 hot-apply a proxy config to a RUNNING phone without a
/// phone restart. Launch-arg phone: restart forwarder on the
/// launch port + clear guest global. Phone launched without a
/// proxy: start forwarder + point guest global at 10.0.2.2:<port>
/// (read back). Returns a Chinese status.
fn hot_apply_proxy(
    sdk_path: &PathBuf,
    serial: &str,
    id: &str,
    cfg: &ProxyConfig,
    device_dir: &std::path::Path,
) -> Result<String, String> {
    // beta.158: guest DNS is forced live too (Private DNS
    // off + resolver -> 10.0.2.2), so even a phone launched
    // without -dns-server can move its DNS path without a
    // restart. Report the applied state honestly.
    let guest_dns = apply_guest_dns_live(sdk_path, serial, id, device_dir);
    let dns_note = match set_proxy::launch_dns_enabled(id, Some(device_dir)) {
        Some(true) => format!(
            " DNS 已同步经新代理解析（本地 DNS 转发运行中；{}）。", guest_dns),
        _ => format!(
            " 客机 DNS 已现场应用（{}）；这台手机启动时未带本地 DNS 参数，如网页仍报 DNS 错误，请重启这台手机。", guest_dns),
    };
    let (port, mode) = set_proxy::hot_start_forwarder(id, cfg, Some(device_dir))?;
    match mode {
        "launch_port" | "last_port" => {
            let _ = apply_proxy_live(sdk_path, serial, None);
            Ok(format!(
                "本地转发器已在原端口 {} 用新配置运行，运行中的手机无需重启、立即生效。{}",
                port, dns_note))
        }
        "already" => Ok(format!(
            "本地转发器已在 127.0.0.1:{} 按当前配置运行。{}", port, dns_note)),
        _ => {
            // Phone was launched without -http-proxy: route via
            // guest global to the forwarder on the host.
            let guest = ProxyConfig {
                host: "10.0.2.2".into(), port, enabled: true,
                kind: "http".into(), username: None, password: None,
            };
            match apply_proxy_live(sdk_path, serial, Some(&guest)) {
                Ok(_) => Ok(format!(
                    "本地转发器已自动启动（127.0.0.1:{}），并已把手机全局代理指向 10.0.2.2:{} 并回读确认，运行中的手机无需重启、立即生效（个别不读系统代理的应用重启手机后经启动参数走代理）。{}",
                    port, port, dns_note)),
                Err(e) => Ok(format!(
                    "本地转发器已自动启动（127.0.0.1:{}），但手机全局代理未能确认写入（{}）。请稍后再点一次启用，或停止再启动手机。",
                    port, e)),
            }
        }
    }
}

/// beta.154 watchdog tick for one running phone: restart a dead /
/// stale-config forwarder, or keep a direct-mode forwarder for a
/// disabled launch-arg phone. Healthy forwarders are untouched.
fn watchdog_proxy(
    config: &Arc<Mutex<Config>>,
    device: &Device,
    proxy_store: &Arc<ProxyStore>,
    device_dir: &std::path::Path,
    emu_port: u16,
    adb_ready: bool,
) {
    let saved = proxy_store.get(&device.id);
    match saved.as_ref().filter(|c| c.enabled) {
        Some(cfg) => {
            if !set_proxy::forwarder_needs_restart(&device.id, cfg) {
                // beta.157: retry a failed DNS bind (53 was busy)
                // without churning the healthy connection forwarder.
                let _ = set_proxy::ensure_dns_forwarder(&device.id, cfg, Some(device_dir));
                // beta.158: a phone that was already running
                // when LaiyuPhone (re)started never got the
                // boot-time guest DNS apply; do it once here.
                if adb_ready && set_proxy::guest_dns_state(&device.id).is_none() {
                    if let Some(sdk) = config.lock().unwrap().sdk_path.as_ref()
                        .map(|p| PathBuf::from(p.as_str()))
                    {
                        let guest = apply_guest_dns_live(
                            &sdk,
                            &format!("emulator-{}", emu_port),
                            &device.id,
                            device_dir,
                        );
                        set_proxy::proxy_log(Some(device_dir),
                            &format!("[看门狗] 客机 DNS 补应用：{}", guest));
                    }
                }
                return;
            }
            let sdk_path = config.lock().unwrap().sdk_path.as_ref()
                .map(|p| PathBuf::from(p.as_str()));
            let msg = match sdk_path {
                Some(sdk) => hot_apply_proxy(
                    &sdk, &format!("emulator-{}", emu_port),
                    &device.id, cfg, device_dir),
                None => set_proxy::hot_start_forwarder(&device.id, cfg, Some(device_dir))
                    .map(|(p, _)| format!("本地转发器已自动恢复（127.0.0.1:{}）", p)),
            };
            match msg {
                Ok(m) => set_proxy::proxy_log(Some(device_dir),
                    &format!("[看门狗] {}", m)),
                Err(e) => set_proxy::proxy_log(Some(device_dir),
                    &format!("[看门狗失败] {}", e)),
            }
        }
        None => {
            if let Some(warning) = set_proxy::recover_forwarder_if_dead(
                &device.id, saved.as_ref(), device_dir,
            ) {
                set_proxy::proxy_log(Some(device_dir), &format!("[看门狗] {}", warning));
            }
        }
    }
}

/// beta.158: force guest DNS onto the local forwarder
/// (Private DNS off + resolver -> 10.0.2.2 via ndc
/// setnetdns/setprop). Returns the card/log summary.
fn apply_guest_dns_live(
    sdk_path: &PathBuf,
    serial: &str,
    id: &str,
    device_dir: &std::path::Path,
) -> String {
    let mut run = |cmd: &str| adb_bridge::shell(sdk_path, serial, cmd);
    set_proxy::apply_guest_dns(id, Some(device_dir), &mut run)
}

/// Apply (or clear) the proxy on a running device and read it back.
/// Retries a few times: right after boot the settings provider may
/// not be ready yet. Honest result either way.
fn apply_proxy_live(
    sdk_path: &PathBuf,
    serial: &str,
    cfg: Option<&ProxyConfig>,
) -> Result<String, String> {
    let (cmd, expected) = match cfg {
        Some(pc) => (
            set_proxy::proxy_apply_command(&pc.host, pc.port),
            Some(set_proxy::proxy_value(&pc.host, pc.port)),
        ),
        None => (set_proxy::PROXY_CLEAR_COMMAND.to_string(), None),
    };
    let mut last = String::new();
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        match adb_bridge::shell(sdk_path, serial, &cmd) {
            Ok(_) => match adb_bridge::shell(sdk_path, serial, set_proxy::PROXY_GET_COMMAND) {
                Ok(readback) => {
                    if set_proxy::proxy_readback_ok(expected.as_deref(), &readback) {
                        return Ok(match &expected {
                            Some(v) => format!("代理已应用到运行中的手机（{}，已回读确认）", v),
                            None => "代理已关闭（已回读确认，手机当前无代理）".to_string(),
                        });
                    }
                    last = format!("回读为「{}」", readback.trim());
                }
                Err(e) => last = e,
            },
            Err(e) => last = e,
        }
    }
    Err(format!(
        "代理设置未能在手机上确认生效（{}）。配置已保存，手机下次启动时会自动重试应用。",
        last
    ))
}

#[derive(Debug, Serialize)]
struct DeviceProxyState {
    /// Saved config with the password removed (never echoed).
    config: Option<ProxyConfig>,
    has_password: bool,
    running: bool,
    /// What the running phone currently reports (`settings get
    /// global http_proxy`), None = no proxy / not running / unreadable.
    device_value: Option<String>,
    /// Honest explanation of device_value (beta.132): for
    /// launch-arg proxies (auth/SOCKS5) the guest global is
    /// deliberately empty, which beta.131 showed as the alarming
    /// and wrong 「手机当前值未读到」.
    device_value_note: String,
    /// Local forwarder state for all proxy kinds (beta.153).
    forwarder_running: bool,
    forwarder_port: Option<u16>,
    forwarder_last_error: Option<String>,
    forwarder_warning: Option<String>,
    /// In-phone evidence: phone connections successfully
    /// established through the forwarder + last target.
    forwarder_success_count: u64,
    forwarder_last_target: Option<String>,
    /// beta.154 diagnostics: attempted / failed / last upstream
    /// status + proxy.log tail (no credentials).
    forwarder_attempted_count: u64,
    forwarder_failed_count: u64,
    forwarder_last_status: Option<String>,
    /// beta.157 local DNS forwarder: running for this device,
    /// mode (经代理/直连/其他手机占用), guest query counts,
    /// last queried name, last status/error. No credentials.
    dns_running: bool,
    dns_mode: Option<String>,
    dns_query_count: u64,
    dns_success_count: u64,
    dns_failed_count: u64,
    dns_last_name: Option<String>,
    dns_last_status: Option<String>,
    /// beta.158 listener self-tests (separate from phone
    /// queries) + guest-side DNS applied state.
    dns_selftest_count: u64,
    dns_selftest_success_count: u64,
    dns_selftest_last_status: Option<String>,
    dns_guest_state: Option<String>,
    proxy_log_tail: Vec<String>,
    proxy_log_path: String,
}

/// Saved per-phone proxy + live device read-back for the UI.
#[tauri::command]
fn get_device_proxy(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    proxy_store: tauri::State<Arc<ProxyStore>>,
    id: String,
) -> Result<DeviceProxyState, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    let running = dev.status == "running" && dev.port != 0;
    let device_value = if running {
        config
            .lock()
            .unwrap()
            .sdk_path
            .as_ref()
            .and_then(|sdk| {
                let serial = format!("emulator-{}", dev.port);
                adb_bridge::shell(&PathBuf::from(sdk), &serial, set_proxy::PROXY_GET_COMMAND).ok()
            })
            .and_then(|out| set_proxy::parse_device_proxy(&out))
    } else {
        None
    };
    let saved = proxy_store.get(&id);
    let device_dir = store.devices_dir.join(&dev.id);
    // beta.154: opening the card on a running phone auto-starts /
    // hot-restarts the forwarder instead of only warning.
    if running {
        watchdog_proxy(&config, &dev, &proxy_store, &device_dir, dev.port, true);
    }
    let (fwd_running, fwd_port, fwd_error, _upstream, fwd_success, fwd_last_target) = set_proxy::forwarder_status(&id);
    let (fwd_attempted, fwd_failed, fwd_last_status) = set_proxy::forwarder_diag(&id);
    let dns = set_proxy::dns_status(&id);
    let launch_arg_proxy = saved.as_ref().map(|c| c.enabled).unwrap_or(false);
    let device_value_note = if !running {
        "手机未运行，启动后按已保存配置应用代理。".to_string()
    } else if launch_arg_proxy {
        // beta.153: all proxies ride the local forwarder via the
        // emulator -http-proxy launch argument; guest global empty
        // is expected, not a failure.
        if fwd_running {
            format!(
                "代理经本地转发器（127.0.0.1:{}）应用，手机内全局代理值为空是正常的。转发器已成功承载 {} 条手机连接{}。",
                fwd_port.unwrap_or(0), fwd_success,
                fwd_last_target.as_ref().map(|t| format!("，最近目标 {}", t)).unwrap_or_default()
            )
        } else {
            "本地转发器没有运行：已尝试自动启动仍未成功，请看下方 proxy.log 最近记录。".to_string()
        }
    } else if device_value.is_some() {
        "手机当前全局代理值如上。".to_string()
    } else {
        "手机当前没有设置全局代理。".to_string()
    };
    let forwarder_warning = if running {
        // Surface (but do not re-trigger) a dead-forwarder state;
        // sync_device_statuses performs same-port recovery.
        let cfg = saved.as_ref().filter(|c| c.enabled);
        match cfg {
            Some(_) if !fwd_running => Some(
                "转发器未运行且自动启动未成功，运行中的手机实际没有走代理。请看下方 proxy.log 最近记录。".to_string(),
            ),
            _ => None,
        }
    } else {
        None
    };
    Ok(DeviceProxyState {
        device_value_note,
        forwarder_running: fwd_running,
        forwarder_port: fwd_port,
        forwarder_last_error: fwd_error,
        forwarder_warning,
        forwarder_success_count: fwd_success,
        forwarder_last_target: fwd_last_target,
        forwarder_attempted_count: fwd_attempted,
        forwarder_failed_count: fwd_failed,
        forwarder_last_status: fwd_last_status,
        dns_running: dns.running,
        dns_mode: dns.mode,
        dns_query_count: dns.query_count,
        dns_success_count: dns.success_count,
        dns_failed_count: dns.failed_count,
        dns_last_name: dns.last_name,
        dns_last_status: dns.last_status,
        dns_selftest_count: dns.selftest_count,
        dns_selftest_success_count: dns.selftest_success_count,
        dns_selftest_last_status: dns.selftest_last_status,
        dns_guest_state: dns.guest_state,
        proxy_log_tail: set_proxy::proxy_log_tail(&device_dir, 12),
        proxy_log_path: device_dir.join(set_proxy::PROXY_LOG_NAME).to_string_lossy().to_string(),
        has_password: saved
            .as_ref()
            .and_then(|c| c.password.as_ref())
            .map(|p| !p.is_empty())
            .unwrap_or(false),
        config: saved.map(|c| c.sanitized()),
        running,
        device_value,
    })
}

/// Save this phone's proxy config (works while stopped — applied
/// automatically on next start/boot) and live-apply + read back
/// when the phone is running. Returns a Chinese status.
#[tauri::command]
fn set_device_proxy(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    proxy_store: tauri::State<Arc<ProxyStore>>,
    id: String,
    host: String,
    port: u16,
    enabled: bool,
    kind: Option<String>,
    username: Option<String>,
    password: Option<String>,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    set_proxy::validate_proxy(&host, port)?;
    let kind = match kind.as_deref() {
        None | Some("http") => "http".to_string(),
        Some("socks5") => "socks5".to_string(),
        Some(other) => return Err(format!("不支持的代理类型「{}」，只支持 HTTP/HTTPS 或 SOCKS5", other)),
    };
    let username = username.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    // Password: empty input keeps the saved one (UI never echoes it);
    // clearing the username clears the password too.
    let previous = proxy_store.get(&id);
    let password = if username.is_none() {
        None
    } else {
        match password.filter(|p| !p.is_empty()) {
            Some(p) => Some(p),
            None => previous.and_then(|c| c.password),
        }
    };
    let cfg = ProxyConfig {
        host: host.trim().to_string(),
        port,
        enabled,
        kind,
        username,
        password,
    };
    proxy_store.set(&id, cfg.clone());
    if dev.status != "running" || dev.port == 0 {
        return Ok(if enabled {
            format!(
                "代理 {} 已保存（手机未运行）。启动手机后代理连接与 DNS 都经本地转发器走代理。",
                cfg.display()
            )
        } else {
            "代理已关闭并保存（手机未运行，下次启动不走代理）。".to_string()
        });
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?,
    );
    let serial = format!("emulator-{}", dev.port);
    let device_dir = store.devices_dir.join(&dev.id);
    if !enabled {
        let _ = apply_proxy_live(&sdk_path, &serial, None);
        // beta.154: a launch-arg phone keeps a direct-mode
        // forwarder on the launch port — closing the proxy to
        // edit it no longer strands the phone offline, and
        // re-enabling hot-restarts on the same port.
        return Ok(match set_proxy::launch_proxy_port(&id, Some(&device_dir)) {
            Some(Some(port)) => match set_proxy::ensure_forwarder_at(
                &id, &ProxyConfig::direct(), Some(&device_dir), port) {
                Ok(p) => format!(
                    "代理已关闭并保存，本地转发器已在原端口 {} 切直连，DNS 已同步切直连解析，运行中的手机已恢复直连上网、无需重启。改好配置再点启用即可热生效。",
                    p),
                Err(e) => {
                    set_proxy::stop_forwarder(&id);
                    format!("代理已关闭并保存，但直连转发器启动失败（{}）。请停止再启动这台手机。", e)
                }
            },
            _ => {
                set_proxy::stop_forwarder(&id);
                "代理已关闭并保存，手机全局代理已清除，运行中的手机已恢复直连、无需重启。".to_string()
            }
        });
    }
    // beta.154: ALWAYS hot-apply while running — including the
    // close -> edit -> re-enable flow, where beta.153 stopped the
    // forwarder on close and then only told the user to restart
    // the phone on re-enable.
    Ok(match hot_apply_proxy(&sdk_path, &serial, &id, &cfg, &device_dir) {
        Ok(m) => format!("代理 {} 已保存并立即生效：{}", cfg.display(), m),
        Err(e) => format!(
            "代理 {} 已保存，但本地转发器自动启动失败（{}）。请看 proxy.log，或停止再启动这台手机。",
            cfg.display(), e),
    })
}

#[tauri::command]
fn enable_proxy(
    proxy_store: tauri::State<Arc<ProxyStore>>,
    id: String,
) -> Result<Option<ProxyConfig>, String> {
    Ok(proxy_store.get(&id))
}


/// 「测试代理」: host-side test of the entered (or saved) upstream
/// before/after saving. Empty password = keep saved (same rule as
/// set_device_proxy); credentials are never logged or returned.
#[tauri::command]
fn test_device_proxy(
    store: tauri::State<Arc<DeviceStore>>,
    proxy_store: tauri::State<Arc<ProxyStore>>,
    id: String,
    host: String,
    port: u16,
    kind: Option<String>,
    username: Option<String>,
    password: Option<String>,
) -> Result<set_proxy::ProxyTestResult, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    set_proxy::validate_proxy(&host, port)?;
    let kind = match kind.as_deref() {
        None | Some("http") => "http".to_string(),
        Some("socks5") => "socks5".to_string(),
        Some(other) => return Err(format!("不支持的代理类型「{}」", other)),
    };
    let username = username.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    let previous = proxy_store.get(&id);
    let password = if username.is_none() {
        None
    } else {
        match password.filter(|p| !p.is_empty()) {
            Some(p) => Some(p),
            None => previous.and_then(|c| c.password),
        }
    };
    let cfg = ProxyConfig {
        host: host.trim().to_string(),
        port,
        enabled: true,
        kind,
        username,
        password,
    };
    // beta.154: when the entered config is the saved enabled one
    // and its forwarder is running, test THROUGH the forwarder
    // simulating the phone's CONNECT; otherwise host-direct.
    let saved_enabled = proxy_store.get(&id).filter(|c| c.enabled);
    let through_forwarder = saved_enabled.as_ref().map(|c|
        c.host.trim() == cfg.host.trim() && c.port == cfg.port
        && c.kind == cfg.kind && c.username == cfg.username
        && set_proxy::forwarder_status(&id).0).unwrap_or(false);
    let result = if through_forwarder {
        set_proxy::self_test_through_forwarder(&id)
    } else {
        set_proxy::test_proxy(&cfg)
    };
    let device_dir = store.devices_dir.join(&dev.id);
    set_proxy::proxy_log(
        Some(&device_dir),
        &format!("[测试代理:{}] {}", result.code, result.summary),
    );
    Ok(result)
}

// ── Performance (beta.132) ──

#[derive(Debug, Serialize)]
struct PerfState {
    perf: device::PerfSettings,
    host_ram_mb: u64,
    host_threads: usize,
    accelerated: bool,
    accel_output: String,
    accel_guidance: String,
    running: bool,
    snapshot_note: String,
    disk_note: String,
}

#[tauri::command]
fn get_perf_state(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<PerfState, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    let (accelerated, accel_output) = match config.lock().unwrap().sdk_path.as_ref() {
        Some(sdk) => emulator::accel_check(&PathBuf::from(sdk)),
        None => (false, "尚未配置 Android SDK 路径".to_string()),
    };
    Ok(PerfState {
        perf: dev.perf.clone(),
        host_ram_mb: device::host_ram_mb(),
        host_threads: device::host_threads(),
        accelerated,
        accel_output,
        accel_guidance: emulator::accel_guidance(accelerated),
        running: dev.status == "running",
        snapshot_note:
            "快照/快速启动保持关闭：快照会恢复旧的内核与 ramdisk 状态，静默撤销 Magisk Root，\
             并冻结身份与代理的启动状态。冷启动慢一些，但 Root/身份/代理每次都真实生效。"
                .to_string(),
        disk_note:
            "手机数据放在 SSD 上启动和运行都会明显更快（机械硬盘是虚拟手机卡顿的常见原因）。"
                .to_string(),
    })
}

/// Save per-phone perf settings; applied at next start (also
/// written into config.ini for external launches).
#[tauri::command]
fn set_device_perf(
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
    ram_mb: u32,
    cpu_cores: u32,
    gpu_mode: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    if !matches!(gpu_mode.as_str(), "auto" | "host" | "software") {
        return Err(format!("不支持的 GPU 模式「{}」（auto/host/software）", gpu_mode));
    }
    let perf = device::PerfSettings { ram_mb, cpu_cores, gpu_mode }.clamped();
    store.set_perf(&id, perf.clone());
    let avd_dir = store.devices_dir.join(&dev.id);
    let config_note = match avd_manager::write_perf_config(&avd_dir, &perf) {
        Ok(()) => "已同步写入 config.ini".to_string(),
        Err(e) => format!("config.ini 同步失败（{}），启动参数仍会生效", e),
    };
    Ok(format!(
        "性能设置已保存：内存 {} MB、CPU {} 核、GPU {}（{}）。{}",
        perf.ram_mb,
        perf.cpu_cores,
        match perf.gpu_mode.as_str() {
            "host" => "主机加速",
            "software" => "软件渲染（SwiftShader，较慢）",
            _ => "自动",
        },
        config_note,
        if dev.status == "running" {
            "手机正在运行，需停止再启动后生效。"
        } else {
            "下次启动手机时生效。"
        }
    ))
}

// ── Profiles ──
#[tauri::command]
fn list_profiles() -> Vec<FingerprintProfile> {
    fingerprint::list_profiles(&paths::profiles_dir())
}

#[tauri::command]
fn create_profile(mut profile: FingerprintProfile) -> Result<FingerprintProfile, String> {
    fingerprint::save_profile(&paths::profiles_dir(), &profile);
    // Derive the API level for the returned profile (not stored in the file).
    profile.api_level = fingerprint::api_level(&profile);
    Ok(profile)
}

#[tauri::command]
fn delete_profile(name: String) -> Result<(), String> {
    fingerprint::delete_profile(&paths::profiles_dir(), &name)
}

#[tauri::command]
fn apply_profile(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    device_id: String,
    profile_name: String,
) -> Result<String, String> {
    let dev = store.get(&device_id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("Device must be running to apply profile".into());
    }
    let profiles = fingerprint::list_profiles(&paths::profiles_dir());
    let profile = profiles.into_iter().find(|p| p.name == profile_name).ok_or("Profile not found")?;
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let serial = format!("emulator-{}", dev.port);
    let result = fingerprint::apply_to_device(&sdk_path, &serial, &profile)?;
    // beta.144: keep the IMEI module's identity.txt in sync (see
    // set_device_identity). Best-effort.
    let _ = imei_module::write_identity_file(
        &sdk_path,
        &serial,
        Some(&profile.imei),
        Some(&profile.imei2),
        Some(&profile.meid),
        Some(&profile.phone_number),
        Some(&profile.sim_operator_name),
        Some(&profile.sim_serial),
    );
    // Persist the profile identity so it is re-applied after reboot,
    // same as a manually applied identity.
    let opt = |v: &String| if v.is_empty() { None } else { Some(v.clone()) };
    store.set_identity(&device_id, crate::device::DeviceIdentity {
        imei: opt(&profile.imei),
        imei2: opt(&profile.imei2),
        meid: opt(&profile.meid),
        phone_number: opt(&profile.phone_number),
        sim_operator: opt(&profile.sim_operator),
        sim_operator_name: opt(&profile.sim_operator_name),
        sim_country: opt(&profile.sim_country),
        sim_serial: opt(&profile.sim_serial),
    });
    store.set_fingerprint_profile(&device_id, Some(profile.name.clone()));
    Ok(result)
}

#[tauri::command]
fn set_device_identity(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    device_id: String,
    imei: Option<String>,
    imei2: Option<String>,
    meid: Option<String>,
    phone_number: Option<String>,
    sim_operator: Option<String>,
    sim_operator_name: Option<String>,
    sim_country: Option<String>,
    sim_serial: Option<String>,
    profile_name: Option<String>,
) -> Result<String, String> {
    for v in [&imei, &imei2] {
        if let Some(v) = v {
            if !v.is_empty() {
                crate::device::validate_imei(v)?;
            }
        }
    }
    let dev = store.get(&device_id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("Device must be running".into());
    }
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let serial = format!("emulator-{}", dev.port);

    // Restart adbd as root via `adb root` (google_apis images only).
    // NOTE: `adb shell root` is a no-op (no `root` binary in the shell) — it
    // must be the top-level `adb root` command. Magisk `su` is the fallback
    // for Play Store images where `adb root` is refused.
    let adb_root_ok = match adb_bridge::adb_root(&sdk_path, &serial) {
        Ok(restarted) => {
            if restarted {
                std::thread::sleep(std::time::Duration::from_millis(800));
                // adbd restart timing: wait for the shell instead
                // of probing into a half-restarted adbd.
                let _ = adb_bridge::wait_ready(&sdk_path, &serial, 10);
            }
            true
        }
        Err(_) => false,
    };
    let use_magisk = !adb_root_ok && fingerprint::has_magisk_retry(&sdk_path, &serial);
    if !adb_root_ok && !use_magisk {
        return Err(format!(
            "无法设置设备身份：此镜像不支持 adb root（Play Store 镜像会拒绝），且未检测到 Magisk。\n{}",
            magisk_root::ROOT_GUIDANCE
        ));
    }
    let set_prop = |key: &str, value: &str| -> Result<(), String> {
        if use_magisk {
            adb_bridge::magisk_resetprop(&sdk_path, &serial, key, value)
        } else {
            adb_bridge::setprop(&sdk_path, &serial, key, value)
        }
    };

    if let Some(v) = &imei { set_prop("persist.radio.imei", v)?; }
    if let Some(v) = &imei2 { set_prop("persist.radio.imei2", v)?; }
    if let Some(v) = &meid { set_prop("persist.radio.meid", v)?; }
    if let Some(v) = &phone_number { set_prop("gsm.sim.phone_number", v)?; }
    if let Some(v) = &sim_operator {
        set_prop("gsm.sim.operator.numeric", v)?;
        set_prop("gsm.operator.numeric", v)?;
    }
    if let Some(v) = &sim_operator_name {
        set_prop("gsm.sim.operator.alpha", v)?;
        set_prop("gsm.operator.alpha", v)?;
    }
    if let Some(v) = &sim_country {
        set_prop("gsm.sim.operator.iso-country", v)?;
        set_prop("gsm.operator.iso-country", v)?;
    }
    if let Some(v) = &sim_serial { set_prop("gsm.sim.serial", v)?; }

    // beta.144: also write identity.txt into the IMEI module dir.
    // com.android.phone cannot read persist.radio.* itself (SELinux
    // property context — beta.143 pass-through), so the module's
    // root companion serves values from this file. Best-effort; the
    // note is appended to the result message below.
    let identity_file_note = imei_module::write_identity_file(
        &sdk_path,
        &serial,
        imei.as_deref(),
        imei2.as_deref(),
        meid.as_deref(),
        phone_number.as_deref(),
        sim_operator_name.as_deref(),
        sim_serial.as_deref(),
    );

    // Persist the identity so it is re-applied after the next boot.
    store.set_identity(&device_id, crate::device::DeviceIdentity {
        imei: imei.clone(),
        imei2: imei2.clone(),
        meid: meid.clone(),
        phone_number: phone_number.clone(),
        sim_operator: sim_operator.clone(),
        sim_operator_name: sim_operator_name.clone(),
        sim_country: sim_country.clone(),
        sim_serial: sim_serial.clone(),
    });

    // beta.151: apply the model identity too. The UI now sends
    // the selected profile; fall back to the attached profile.
    // Before this, 应用身份 never touched ro.product.model, so
    // About phone kept sdk_gphone64_x86_64 while IMEI/phone/SIM
    // applied fine. Persist the profile so boot auto-apply and
    // restart keep the model.
    let model_note = match fingerprint::resolve_profile_name(
        profile_name.as_deref(),
        dev.fingerprint_profile.as_deref(),
    ) {
        None => "; Model 未更改：未选择机型资料（在上方选择 Pixel 9 等资料后再点「应用身份」）".to_string(),
        Some(name) => {
            let profiles = fingerprint::list_profiles(&paths::profiles_dir());
            match profiles.into_iter().find(|p| p.name == name) {
                Some(profile) => {
                    store.set_fingerprint_profile(&device_id, Some(profile.name.clone()));
                    fingerprint::apply_model_identity(&sdk_path, &serial, &profile)
                }
                None => format!("; Model 未更改：机型资料「{}」不存在，请重新选择资料", name),
            }
        }
    };

    // Restart the radio (vendor.ril-daemon on Android 15) so the
    // telephony stack re-queries the modem instead of keeping a cached
    // Unknown IMEI. Failures are reported, not swallowed.
    adb_bridge::restart_radio(&sdk_path, &serial, use_magisk)
        .map_err(|e| format!("身份属性已写入，但重启 radio 失败：{}", e))?;

    // Read back what actually took effect and report it honestly.
    // The stock modem simulator hardcodes its IMEI and ignores
    // persist.radio.imei; the Laiyu IMEI Magisk/Zygisk module is what
    // makes Settings report the custom value. Note the service-call
    // read-back may bypass the module's client-side intercept, so a
    // mismatch here is guidance, not proof of failure — Settings is
    // authoritative.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let prop_imei = adb_bridge::getprop(&sdk_path, &serial, "persist.radio.imei")
        .unwrap_or_default();
    let telephony_imei = adb_bridge::telephony_imei(&sdk_path, &serial);
    let mut msg = String::from("身份已应用，radio 已重启");
    if let Some(want) = &imei {
        if !want.is_empty() && prop_imei != *want {
            return Err(format!(
                "IMEI 属性回读不一致：写入 {}，读回 {}",
                want,
                if prop_imei.is_empty() { "<空>" } else { &prop_imei }
            ));
        }
    }
    match &telephony_imei {
        Some(actual) => {
            msg.push_str(&format!("；系统当前报告 IMEI {}", actual));
            if let Some(want) = &imei {
                if !want.is_empty() && actual != want {
                    let st = imei_module::status(&sdk_path, &serial);
                    if st.module_installed && !st.module_pending_reboot {
                        msg.push_str(
                            "（service call 回读可能绕过模块的客户端拦截，请以设置→关于手机显示为准；\
                             若设置里仍是固定值，确认已重启手机并查看下方模块状态/日志）",
                        );
                    } else if st.magisk {
                        msg.push_str(
                            "（模拟器 modem 的 IMEI 是写死的，需安装下方「IMEI 模块」并重启手机，\
                             设置里才会显示自定义 IMEI）",
                        );
                    } else {
                        msg.push_str(
                            "（未检测到 Magisk：设置里只能显示 modem 固定 IMEI。\
                             先用「Magisk Root」root 后安装 IMEI 模块并重启，才能显示自定义 IMEI）",
                        );
                    }
                }
            }
        }
        None => {
            msg.push_str("；未能回读系统 IMEI，请到设置→关于手机确认（若仍 Unknown，请重启手机后再看）");
        }
    }
    msg.push_str(&model_note);
    msg.push_str(&format!("；{}", identity_file_note));
    Ok(msg)
}

// ── Extras: Recording, Clipboard, GPS, Logcat ──
#[tauri::command]
fn start_screen_record(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    rec_store: tauri::State<Arc<RecordingStore>>,
    id: String,
) -> Result<(), String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    extras::start_recording(&sdk_path, &serial, &id, &rec_store)
}

#[tauri::command]
fn stop_screen_record(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    rec_store: tauri::State<Arc<RecordingStore>>,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let local_dir = std::env::temp_dir().join("laiyu_recordings");
    extras::stop_recording(&sdk_path, &serial, &id, &rec_store, &local_dir)
        .map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
fn clipboard_sync(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
    direction: String,
    text: Option<String>,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    extras::sync_clipboard(&sdk_path, &serial, &direction, text.as_deref())
}

#[tauri::command]
fn gps_set(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
    lat: f64,
    lon: f64,
) -> Result<(), String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    extras::set_gps(&sdk_path, &serial, lat, lon)
}

#[tauri::command]
fn logcat_start(
    app: tauri::AppHandle,
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    logcat_store: tauri::State<Arc<LogcatStore>>,
    id: String,
) -> Result<(), String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    extras::stream_logcat(&sdk_path, &serial, &id, &logcat_store, app)
}

#[tauri::command]
fn logcat_stop(
    logcat_store: tauri::State<Arc<LogcatStore>>,
    id: String,
) -> Result<(), String> {
    extras::stop_logcat(&id, &logcat_store)
}

// ── API Server ──
#[tauri::command]
fn start_api_server(
    api_state: tauri::State<Arc<api_server::AppState>>,
    config: tauri::State<Arc<Mutex<Config>>>,
    port: u16,
) -> Result<String, String> {
    api_server::start_api_server(api_state.inner().clone(), port)?;
    let token = config.lock().unwrap().api_token.clone();
    Ok(format!(
        "API server started on port {port}.\nAuth header required: x-api-token: {token}"
    ))
}

#[tauri::command]
fn stop_api_server() -> Result<String, String> {
    api_server::stop_api_server()?;
    Ok("API server stopped".to_string())
}

// ── File Explorer ──

#[tauri::command]
fn list_files(config: tauri::State<Arc<Mutex<Config>>>, store: tauri::State<Arc<DeviceStore>>, id: String, path: String) -> Result<Vec<FileEntry>, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let quoted_path = path.replace('\'', "'\\''");
    let output = adb_bridge::shell(&sdk_path, &serial, &format!("ls -la '{}'", quoted_path))?;
    let mut entries = Vec::new();
    for line in output.lines() {
        // Skip "total" line
        if line.starts_with("total ") {
            continue;
        }
        // Skip empty lines
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Parse: drwxr-xr-x  2 root root 4096 2024-01-01 12:00 name   (toybox ISO date)
        // or:     -rw-r--r--  1 root root  123 Jan  1 12:00 name      (GNU-style date)
        // Columns 0-4 are fixed (perms, nlink, owner, group, size); the date is
        // either 2 fields (ISO) or 3 fields (GNU), so the name column shifts.
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 7 {
            continue;
        }
        let perms = parts[0].to_string();
        let is_dir = perms.starts_with('d');
        // Size is the 5th column (0-indexed: 4)
        let size: u64 = parts[4].parse().unwrap_or(0);
        // ISO date ("2024-01-01") → name starts at column 7; GNU ("Jan") → column 8.
        let name_start = if parts[5].contains('-') { 7 } else { 8 };
        if parts.len() <= name_start {
            continue;
        }
        // Name may contain spaces — reconstruct from the remaining columns.
        let name_raw = parts[name_start..].join(" ");
        // Strip symlink target: "name -> /path/to/target" → "name"
        let name = match name_raw.find(" -> ") {
            Some(idx) => name_raw[..idx].to_string(),
            None => name_raw,
        };
        entries.push(FileEntry { name, is_dir, size, permissions: perms });
    }
    Ok(entries)
}

#[tauri::command]
fn pull_file(config: tauri::State<Arc<Mutex<Config>>>, store: tauri::State<Arc<DeviceStore>>, id: String, remote_path: String, local_path: String) -> Result<(), String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    adb_bridge::pull(&sdk_path, &serial, &remote_path, &local_path)
}

#[tauri::command]
fn push_file(config: tauri::State<Arc<Mutex<Config>>>, store: tauri::State<Arc<DeviceStore>>, id: String, local_path: String, remote_path: String) -> Result<(), String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    let serial = format!("emulator-{}", dev.port);
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    adb_bridge::push(&sdk_path, &serial, &local_path, &remote_path)
}

// ── Host File Explorer ──

#[tauri::command]
fn list_host_files(path: String) -> Result<Vec<FileEntry>, String> {
    let dir_path = std::path::Path::new(&path);
    if !dir_path.exists() {
        return Err(format!("Path does not exist: {}", path));
    }
    if !dir_path.is_dir() {
        return Err(format!("Not a directory: {}", path));
    }
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir_path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let permissions = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = meta.permissions().mode() & 0o777;
                format!("{}{}{}{}{}{}{}{}{}{}",
                    if meta.is_dir() { 'd' } else { '-' },
                    if mode & 0o400 != 0 { 'r' } else { '-' },
                    if mode & 0o200 != 0 { 'w' } else { '-' },
                    if mode & 0o100 != 0 { 'x' } else { '-' },
                    if mode & 0o040 != 0 { 'r' } else { '-' },
                    if mode & 0o020 != 0 { 'w' } else { '-' },
                    if mode & 0o010 != 0 { 'x' } else { '-' },
                    if mode & 0o004 != 0 { 'r' } else { '-' },
                    if mode & 0o002 != 0 { 'w' } else { '-' },
                    if mode & 0o001 != 0 { 'x' } else { '-' },
                )
            }
            #[cfg(not(unix))]
            {
                if meta.is_dir() { "drwxr-xr-x".to_string() } else { "-rw-r--r--".to_string() }
            }
        };
        entries.push(FileEntry {
            name: entry.file_name().to_string_lossy().to_string(),
            is_dir: meta.is_dir(),
            size: meta.len(),
            permissions,
        });
    }
    // Directories first, then alphabetical
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    Ok(entries)
}

// ── Batch operations ──

#[derive(Debug, Serialize)]
struct BatchResult {
    success: Vec<String>,
    failed: Vec<BatchFailure>,
}

#[derive(Debug, Serialize)]
struct BatchFailure {
    id: String,
    error: String,
}

#[tauri::command]
async fn batch_start(
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    emu_store: tauri::State<'_, Arc<EmulatorStore>>,
    proxy_store: tauri::State<'_, Arc<ProxyStore>>,
    ids: Vec<String>,
) -> Result<BatchResult, String> {
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    // Batch start honours the same "默认无界面启动手机" setting as single start.
    let headless = config.lock().unwrap().default_headless;
    let mut result = BatchResult { success: vec![], failed: vec![] };

    for id in &ids {
        let dev = match store.get(id) {
            Some(d) => d,
            None => {
                result.failed.push(BatchFailure { id: id.clone(), error: "Device not found".into() });
                continue;
            }
        };
        if dev.status == "running" {
            result.failed.push(BatchFailure { id: id.clone(), error: "Already running".into() });
            continue;
        }
        let profile = dev.fingerprint_profile.as_ref().and_then(|name| {
            fingerprint::list_profiles(&paths::profiles_dir())
                .into_iter().find(|p| &p.name == name)
        });
        let ramdisk = patched_ramdisk_for(&store, &dev);
        let device_dir = store.devices_dir.join(&dev.id);
        let launch_proxy =
            set_proxy::launch_proxy_url(id, proxy_store.get(id).as_ref(), Some(&device_dir));
        let device_dir_boot = device_dir.clone();
        let id_boot = id.clone();
        let opts = emulator::LaunchOptions {
            headless,
            ramdisk: ramdisk.as_ref(),
            http_proxy: launch_proxy.as_deref(),
            dns_server: set_proxy::launch_dns_server(id),
            perf: dev.perf.clone(),
            device_dir: Some(device_dir),
        };
        match emu_store.start(&sdk_path, &dev.avd_name, &opts) {
            Ok(port) => {
                store.update_port(id, port);
                store.update_status(id, "running");
                // Re-apply identity and persisted proxy after boot (fire-and-forget)
                let proxy_cfg = proxy_store.get(id).filter(|p| p.enabled);
                {
                    let sdk = sdk_path.clone();
                    let serial = format!("emulator-{}", port);
                    std::thread::spawn(move || {
                        let adb = sdk::get_adb_path(&sdk);
                        wait_for_boot(&adb, &serial);
                        for cmd in emulator::animation_off_commands() {
                            let _ = adb_bridge::shell(&sdk, &serial, cmd);
                        }
                        if let Some(fp) = profile {
                            let _ = fingerprint::apply_to_device(&sdk, &serial, &fp);
                        }
                        if proxy_cfg.is_some() {
                            let _ = apply_proxy_live(&sdk, &serial, None);
                            let _ = apply_guest_dns_live(
                                &sdk, &serial, &id_boot, &device_dir_boot);
                        }
                    });
                }
                result.success.push(id.clone());
            }
            Err(e) => {
                result.failed.push(BatchFailure { id: id.clone(), error: e });
            }
        }
    }
    Ok(result)
}

#[tauri::command]
async fn batch_stop(
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    emu_store: tauri::State<'_, Arc<EmulatorStore>>,
    ids: Vec<String>,
) -> Result<BatchResult, String> {
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let mut result = BatchResult { success: vec![], failed: vec![] };

    for id in &ids {
        let dev = match store.get(id) {
            Some(d) => d,
            None => {
                result.failed.push(BatchFailure { id: id.clone(), error: "Device not found".into() });
                continue;
            }
        };
        if dev.status != "running" {
            result.failed.push(BatchFailure { id: id.clone(), error: "Not running".into() });
            continue;
        }
        emu_store.stop(&sdk_path, &dev.avd_name, dev.port);
        set_proxy::stop_forwarder(id);
        store.update_status(id, "stopped");
        result.success.push(id.clone());
    }
    Ok(result)
}

#[tauri::command]
async fn batch_delete(
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    emu_store: tauri::State<'_, Arc<EmulatorStore>>,
    ids: Vec<String>,
) -> Result<BatchResult, String> {
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let mut result = BatchResult { success: vec![], failed: vec![] };

    for id in &ids {
        if let Some(dev) = store.get(id) {
            if dev.status == "running" {
                emu_store.stop(&sdk_path, &dev.avd_name, dev.port);
            }
            set_proxy::stop_forwarder(id);
            let _ = avd_manager::delete_avd(&sdk_path, &dev.avd_name);
        }
        store.remove(id);
        result.success.push(id.clone());
    }
    Ok(result)
}

// ── Device Extras: Android ID, WiFi MAC, Timezone, Locale ──

#[tauri::command]
fn set_device_extras(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
    android_id: Option<String>,
    wifi_mac: Option<String>,
    timezone: Option<String>,
    locale: Option<String>,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("Device must be running".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    let serial = format!("emulator-{}", dev.port);
    let mut applied = vec![];

    let use_magisk = adb_bridge::has_magisk(&sdk_path, &serial);
    let run = |cmd: &str| -> Result<String, String> {
        if use_magisk {
            adb_bridge::su_shell(&sdk_path, &serial, cmd)
        } else {
            adb_bridge::shell(&sdk_path, &serial, cmd)
        }
    };

    if let Some(ref aid) = android_id {
        run(&format!("settings put secure android_id {}", aid))?;
        applied.push(format!("Android ID → {}", aid));
    }

    if let Some(ref mac) = wifi_mac {
        // Try wlan0 first, fall back to eth0 (emulator uses eth0 for WiFi simulation)
        let mac_cmd = format!(
            "ip link set wlan0 address {mac} 2>/dev/null || ip link set eth0 address {mac}",
            mac = mac
        );
        run(&mac_cmd)?;
        applied.push(format!("WiFi MAC → {}", mac));
    }

    if let Some(ref tz) = timezone {
        run(&format!("settings put global time_zone '{}'", tz))?;
        if use_magisk {
            let _ = adb_bridge::magisk_resetprop(&sdk_path, &serial, "persist.sys.timezone", tz);
        } else {
            let _ = adb_bridge::setprop(&sdk_path, &serial, "persist.sys.timezone", tz);
        }
        applied.push(format!("Timezone → {}", tz));
    }

    if let Some(ref loc) = locale {
        // system_locales for API 24+; system locale for older
        let _ = run(&format!("settings put system system_locales '{}'", loc));
        let _ = run(&format!("settings put system locale '{}'", loc));
        // Broadcast locale change so running apps pick it up
        let _ = run("am broadcast -a android.intent.action.LOCALE_CHANGED");
        applied.push(format!("Locale → {}", loc));
    }

    if applied.is_empty() {
        return Err("No values provided".into());
    }
    Ok(applied.join("\n"))
}

// ── Root ──

#[tauri::command]
fn toggle_root(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("Device must be running to toggle root".into());
    }
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let serial = format!("emulator-{}", dev.port);
    
    if dev.root_enabled {
        let adb = sdk::get_adb_path(&sdk_path);
        let out = sdk::new_command(&adb)
            .args(["-s", &serial, "unroot"])
            .output()
            .map_err(|e| format!("ADB error: {}", e))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if out.status.success() || stdout.contains("not running as root") || stdout.contains("restarting") {
            store.set_root(&id, false);
            Ok("Root disabled".to_string())
        } else {
            Err(format!("adb unroot failed: {}", stdout.trim()))
        }
    } else {
        let adb = sdk::get_adb_path(&sdk_path);
        let output = sdk::new_command(&adb)
            .args(["-s", &serial, "root"])
            .output()
            .map_err(|e| format!("ADB error: {}", e))?;
        
        let out = String::from_utf8_lossy(&output.stdout);
        let err = String::from_utf8_lossy(&output.stderr);
        let combined = format!("{}{}", out, err).to_lowercase();

        if combined.contains("already running as root") || output.status.success() {
            store.set_root(&id, true);
            Ok("Root enabled (adb root — ADB daemon runs as root)".to_string())
        } else if combined.contains("cannot run as root") || combined.contains("production build") || combined.contains("not allowed") {
            Err(
                format!(
                    "此系统镜像不支持 adb root（Play Store 镜像会拒绝）。\n\
                     可改用 google_apis（非 Play Store）镜像，或用 Magisk Root：{}",
                    magisk_root::ROOT_GUIDANCE
                )
            )
        } else {
            Err(format!(
                "adb root failed.\n\nOutput: {}\n\nTip: Use a 'google_apis' (non-Play Store) system image.",
                combined.trim()
            ))
        }
    }
}

// ── System Disk Mode ──

#[tauri::command]
fn toggle_writable_system(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("Device must be running to change system disk mode".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    let serial = format!("emulator-{}", dev.port);
    let adb = sdk::get_adb_path(&sdk_path);

    if dev.writable_system {
        // Switch back to read-only
        let _ = sdk::new_command(&adb)
            .args(["-s", &serial, "shell", "mount", "-o", "remount,ro", "/system"])
            .output();
        store.set_writable_system(&id, false);
        Ok("System disk set to read-only".to_string())
    } else {
        // Ensure adb is running as root first
        let root_out = sdk::new_command(&adb)
            .args(["-s", &serial, "root"])
            .output()
            .map_err(|e| format!("adb root error: {}", e))?;

        let root_stdout = String::from_utf8_lossy(&root_out.stdout);
        if !root_out.status.success()
            && !root_stdout.contains("already running as root")
            && !root_stdout.contains("restarting adbd as root")
        {
            return Err(
                "Root required for writable system. Use a google_apis (non-Play Store) system image and enable root first.".to_string()
            );
        }

        // Wait briefly for adbd to restart as root
        std::thread::sleep(std::time::Duration::from_millis(800));

        let remount_out = sdk::new_command(&adb)
            .args(["-s", &serial, "remount"])
            .output()
            .map_err(|e| format!("adb remount error: {}", e))?;

        if !remount_out.status.success() {
            let stderr = String::from_utf8_lossy(&remount_out.stderr);
            return Err(format!("adb remount failed: {}", stderr));
        }
        store.set_writable_system(&id, true);
        store.set_root(&id, true);
        Ok("System disk set to writable (changes are runtime only — reboot resets)".to_string())
    }
}

// ── Magisk Root (beta.131: headless, per-AVD, verified) ──

/// Wait for `sys.boot_completed=1` on `serial`, logging progress.
/// Hard timeout: a phone that never finishes booting is an error,
/// not a silent success.
fn wait_boot_completed_logged(
    sdk_path: &PathBuf,
    serial: &str,
    timeout_secs: u64,
    log_path: &PathBuf,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if let Ok(out) = magisk_root::adb(
            sdk_path,
            serial,
            &["shell", "getprop", "sys.boot_completed"],
            std::time::Duration::from_secs(15),
            log_path,
        ) {
            if out.stdout.trim() == "1" {
                magisk_root::log_line(log_path, "[boot_completed=1]");
                return Ok(());
            }
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "等待手机开机完成超时（{} 秒，sys.boot_completed 未变为 1）",
                timeout_secs
            ));
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}

/// Run the four root probes once and classify (beta.132).
/// Retries only daemon-not-ready signals — classified failures
/// (toybox su, auth/setup pending, wrong version) are reported
/// immediately instead of spamming the same error six times.
fn run_root_probes(
    sdk_path: &PathBuf,
    serial: &str,
    log_path: &PathBuf,
) -> magisk_root::RootProbes {
    let run = |cmd: &str| -> String {
        match magisk_root::adb(
            sdk_path,
            serial,
            &["shell", cmd],
            std::time::Duration::from_secs(20),
            log_path,
        ) {
            Ok(out) => format!("{}{}", out.stdout, out.stderr),
            Err(e) => e,
        }
    };
    magisk_root::RootProbes {
        magisk_direct: run("magisk -v"),
        su_magisk: run("su -c 'magisk -v'"),
        pidof_magiskd: run("pidof magiskd"),
        ls_su: run("ls -l /system/bin/su"),
    }
}

/// beta.139: auto-grant Shell (uid 2000) permanent su after
/// magiskd is detected. beta.138 proved the core works on the
/// user's phone (magiskd running, magisk -v 30.6) yet reported
/// su_denied because Shell had never been granted. Best-effort
/// and fully logged: try as Shell first, then `adb root`
/// (userdebug images) + the idempotent policy REPLACE, then
/// `adb unroot` so the re-probe really runs as Shell uid 2000 —
/// probing while adbd is root would fake su success. Returns
/// true when a grant command ran as root (or as Shell without
/// an obvious refusal); the caller re-probes and classifies.
fn attempt_shell_su_grant(
    sdk_path: &PathBuf,
    serial: &str,
    log_path: &PathBuf,
) -> bool {
    let grant_cmd = magisk_root::shell_su_grant_cmd();
    magisk_root::log_line(
        log_path,
        "[step] magiskd 已在运行但 Shell su 未授权，自动授权 Shell（uid 2000，policy=2 永久允许 + root_access=3）",
    );
    // 1. As Shell (daemon may accept; harmless if refused).
    if let Ok(out) = magisk_root::adb(
        sdk_path, serial, &["shell", &grant_cmd],
        std::time::Duration::from_secs(20), log_path,
    ) {
        let text = format!("{}{}", out.stdout, out.stderr);
        if out.success && text.contains("policy=2") {
            magisk_root::log_line(log_path, "[step] Shell su 授权已写入（Shell 身份）");
            return true;
        }
        magisk_root::log_line(
            log_path,
            &format!("[step] Shell 身份写授权未确认（{}），改走 adb root", text.trim()),
        );
    }
    // 2. adb root (google_apis/userdebug), grant as root, unroot.
    let root_out = match magisk_root::adb(
        sdk_path, serial, &["root"],
        std::time::Duration::from_secs(30), log_path,
    ) {
        Ok(o) => o,
        Err(e) => {
            magisk_root::log_line(log_path, &format!("[警告] 自动授权 adb root 失败：{}", e));
            return false;
        }
    };
    let root_text = format!("{}{}", root_out.stdout, root_out.stderr);
    if root_text.contains("cannot run as root") || root_text.contains("production builds") {
        magisk_root::log_line(
            log_path,
            &format!("[警告] 此镜像拒绝 adb root（{}），自动授权无法执行", root_text.trim()),
        );
        return false;
    }
    if let Err(e) = wait_boot_completed_logged(sdk_path, serial, 120, log_path) {
        magisk_root::log_line(log_path, &format!("[警告] 自动授权等待开机失败：{}", e));
        let _ = magisk_root::adb(
            sdk_path, serial, &["unroot"],
            std::time::Duration::from_secs(30), log_path,
        );
        return false;
    }
    let granted = match magisk_root::adb(
        sdk_path, serial, &["shell", &grant_cmd],
        std::time::Duration::from_secs(30), log_path,
    ) {
        Ok(out) => {
            let text = format!("{}{}", out.stdout, out.stderr);
            let ok = out.success && text.contains("policy=2");
            magisk_root::log_line(
                log_path,
                &format!(
                    "[step] root 身份写 Shell su 授权{}：{}",
                    if ok { "成功" } else { "未确认" },
                    text.trim()
                ),
            );
            // Also re-probe su -c id as root for the log.
            let _ = magisk_root::adb(
                sdk_path, serial, &["shell", "su -c id"],
                std::time::Duration::from_secs(20), log_path,
            );
            ok
        }
        Err(e) => {
            magisk_root::log_line(log_path, &format!("[警告] 自动授权命令失败：{}", e));
            false
        }
    };
    // Always drop adbd back to Shell before re-probing.
    let _ = magisk_root::adb(
        sdk_path, serial, &["unroot"],
        std::time::Duration::from_secs(30), log_path,
    );
    let _ = wait_boot_completed_logged(sdk_path, serial, 120, log_path);
    granted
}

fn probe_root(
    sdk_path: &PathBuf,
    serial: &str,
    log_path: &PathBuf,
) -> (magisk_root::RootProbeClass, magisk_root::RootProbes) {
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        let probes = run_root_probes(sdk_path, serial, log_path);
        let class = magisk_root::classify_root_probes(&probes);
        magisk_root::log_line(
            log_path,
            &format!("[探针分类:{}] {}", class.code(), class.summary()),
        );
        // beta.139: daemon running + magisk -v ok = root core
        // succeeded even if su is initially denied. Auto-grant
        // Shell and re-probe; only a grant that fails to take
        // effect stays su_denied. One attempt per probe_root.
        if magisk_root::should_attempt_shell_su_grant(&class, &probes) {
            let wrote = attempt_shell_su_grant(sdk_path, serial, log_path);
            magisk_root::log_line(
                log_path,
                &format!(
                    "[step] 自动授权{}，以 Shell 身份复探 su",
                    if wrote { "已写入" } else { "未能写入" }
                ),
            );
            let probes2 = run_root_probes(sdk_path, serial, log_path);
            let _ = magisk_root::adb(
                sdk_path, serial, &["shell", "su -c id"],
                std::time::Duration::from_secs(20), log_path,
            );
            let class2 = magisk_root::classify_root_probes(&probes2);
            magisk_root::log_line(
                log_path,
                &format!("[授权后探针分类:{}] {}", class2.code(), class2.summary()),
            );
            if !class2.retryable() {
                return (class2, probes2);
            }
            if attempt == 3 {
                return (magisk_root::RootProbeClass::DaemonNotReady, probes2);
            }
            continue;
        }
        if !class.retryable() {
            return (class, probes);
        }
        if attempt == 3 {
            return (magisk_root::RootProbeClass::DaemonNotReady, probes);
        }
    }
    unreachable!()
}

/// Collect boot evidence after a core-absent cold start
/// (beta.135): distinguishes patched ramdisk bypassed vs
/// magiskinit abandoned. Every probe is logged to
/// magisk-root.log; the summary carries the verdict line.
fn collect_boot_evidence(
    sdk_path: &PathBuf,
    serial: &str,
    log_path: &PathBuf,
) -> magisk_root::BootEvidence {
    magisk_root::log_line(log_path, "[step] 采集开机证据（区分补丁 ramdisk 被绕过 / magiskinit 放弃接管）");
    let run = |cmd: &str| -> String {
        match magisk_root::adb(
            sdk_path, serial, &["shell", cmd],
            std::time::Duration::from_secs(30), log_path,
        ) {
            Ok(out) => format!("{}{}", out.stdout, out.stderr),
            Err(e) => e,
        }
    };
    let evidence = magisk_root::BootEvidence {
        avd_name: run("getprop ro.boot.qemu.avd_name"),
        cmdline: run("cat /proc/cmdline"),
        root_ls: run("ls -la /"),
        debug_ramdisk_ls: run("ls -la /debug_ramdisk"),
        sbin_ls: run("ls -la /sbin"),
        logcat_magisk: run("logcat -d | grep -iE 'magisk|init-ld|second stage' | head -n 100"),
        build_type: run("getprop ro.build.type"),
        crypto_state: run("getprop ro.crypto.state"),
        debuggable: run("getprop ro.debuggable"),
        block_by_name: run("ls -la /dev/block/by-name 2>&1 | head -n 40"),
        mount_data: run("mount | grep -E ' /data | /metadata |debug_ramdisk|magisk'"),
        logcat_init: run("logcat -d | grep -iE 'magisk|init-ld|init first stage|init second stage|avc: denied' | head -n 100"),
        getenforce: run("getenforce"),
        sdcard_ls: run("ls -la /sdcard"),
        proc_mounts_magisk: run("grep -E 'magisk|debug_ramdisk' /proc/mounts"),
    };
    magisk_root::log_line(log_path, &format!("[开机证据] {}", evidence.summary_line()));
    evidence
}

/// Stop the emulator process and cold-start it with the patched
/// ramdisk, then probe + classify. Returns (new port, class,
/// probes, boot evidence when core-absent); the caller owns
/// state transitions (verified/pending).
fn cold_start_with_ramdisk(
    sdk_path: &PathBuf,
    store: &DeviceStore,
    emu_store: &EmulatorStore,
    dev: &Device,
    headless: bool,
    patched: &PathBuf,
    log_path: &PathBuf,
    launch_proxy: Option<&str>,
) -> Result<(u16, magisk_root::RootProbeClass, magisk_root::RootProbes, Option<magisk_root::BootEvidence>), String> {
    magisk_root::log_line(log_path, "[step] 停止模拟器进程，准备冷启动");
    emu_store.stop(sdk_path, &dev.avd_name, dev.port);
    store.update_status(&dev.id, "stopped");
    // Give the old process/serial time to disappear so the new
    // cold boot is not confused with the pre-root session.
    for _ in 0..15 {
        if dev.port == 0 || !EmulatorStore::is_alive(sdk_path, dev.port) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    std::thread::sleep(std::time::Duration::from_secs(2));

    magisk_root::log_line(
        log_path,
        &format!("[step] 冷启动（-ramdisk {}）", patched.display()),
    );
    let device_dir = store.devices_dir.join(&dev.id);
    let opts = emulator::LaunchOptions {
        headless,
        ramdisk: Some(patched),
        http_proxy: launch_proxy,
        dns_server: set_proxy::launch_dns_server(&dev.id),
        perf: dev.perf.clone(),
        device_dir: Some(device_dir),
    };
    let port = emu_store
        .start(sdk_path, &dev.avd_name, &opts)
        .map_err(|e| format!("冷启动失败：{}", e))?;
    store.update_port(&dev.id, port);
    store.update_status(&dev.id, "running");
    let serial = format!("emulator-{}", port);
    magisk_root::log_line(log_path, &format!("[step] 等待开机完成（{}）", serial));
    wait_boot_completed_logged(sdk_path, &serial, 300, log_path)?;
    for cmd in emulator::animation_off_commands() {
        let _ = adb_bridge::shell(sdk_path, &serial, cmd);
    }
    magisk_root::log_line(log_path, "[step] 验证 su / Magisk（四探针分类）");
    let (class, probes) = probe_root(sdk_path, &serial, log_path);
    let evidence = if class == magisk_root::RootProbeClass::CoreAbsent {
        Some(collect_boot_evidence(sdk_path, &serial, log_path))
    } else {
        None
    };
    Ok((port, class, probes, evidence))
}


/// beta.137: pre-seed /data/adb/magisk BEFORE the cold start
/// with the patched ramdisk. magiskd decides environment
/// completeness once at startup; files arriving after that boot
/// are only noticed by the next one, and beta.136's core never
/// came up at all with an unseeded env. Best-effort: images
/// refusing adb root (Play Store) log and continue — the
/// post-cold-start EnvFix remains as fallback.
fn preseed_magisk_env(
    sdk_path: &PathBuf,
    serial: &str,
    guest_dir: &str,
    log_path: &PathBuf,
) -> bool {
    magisk_root::log_line(
        log_path,
        "[step] 冷启动前预置 /data/adb/magisk 环境（adb root；镜像拒绝时跳过，冷启动后 EnvFix 兜底）",
    );
    let root_out = match magisk_root::adb(
        sdk_path, serial, &["root"],
        std::time::Duration::from_secs(30), log_path,
    ) {
        Ok(o) => o,
        Err(e) => {
            magisk_root::log_line(log_path, &format!("[警告] 预置环境 adb root 失败：{}", e));
            return false;
        }
    };
    let root_text = format!("{}{}", root_out.stdout, root_out.stderr);
    if root_text.contains("cannot run as root") || root_text.contains("production builds") {
        magisk_root::log_line(
            log_path,
            &format!("[警告] 此镜像拒绝 adb root（{}），跳过环境预置", root_text.trim()),
        );
        return false;
    }
    if let Err(e) = wait_boot_completed_logged(sdk_path, serial, 120, log_path) {
        magisk_root::log_line(log_path, &format!("[警告] 预置环境等待开机失败：{}", e));
        return false;
    }
    match magisk_root::adb_ok(
        sdk_path, serial, &["shell", &magisk_root::env_build_cmd(guest_dir)],
        std::time::Duration::from_secs(60), log_path, "预置 /data/adb/magisk 环境",
    ) {
        Ok(_) => {
            magisk_root::log_line(log_path, "[step] /data/adb/magisk 环境已预置");
            true
        }
        Err(e) => {
            magisk_root::log_line(log_path, &format!("[警告] 预置环境失败：{}", e));
            false
        }
    }
}

/// EnvFix fallback (beta.135, rootAVD EnvFixTask equivalent,
/// independently implemented): magiskinit ran but abandoned
/// takeover because the Magisk environment under /data/adb was
/// never built ("patched but no core" is a known AVD shape).
/// On google_apis (userdebug) images `adb root` works: build
/// /data/adb/magisk from the patch assets already in the guest,
/// then cold start and re-probe. One attempt, fully logged.
/// Caller gates this on boot evidence (magiskinit-abandoned +
/// userdebug); Play Store images never reach here.
#[allow(clippy::too_many_arguments)]
fn env_fix_and_reprobe(
    sdk_path: &PathBuf,
    store: &DeviceStore,
    emu_store: &EmulatorStore,
    dev: &Device,
    headless: bool,
    patched: &PathBuf,
    log_path: &PathBuf,
    launch_proxy: Option<&str>,
    guest_dir: &str,
) -> Result<(u16, magisk_root::RootProbeClass, magisk_root::RootProbes, Option<magisk_root::BootEvidence>), String> {
    let serial = format!("emulator-{}", dev.port);
    magisk_root::log_line(
        log_path,
        "[step] EnvFix：magiskinit 已运行但环境未建，adb root 构建 /data/adb/magisk 后冷启动再验证（只尝试一次）",
    );
    let root_out = magisk_root::adb(
        sdk_path, &serial, &["root"],
        std::time::Duration::from_secs(30), log_path,
    )?;
    let root_text = format!("{}{}", root_out.stdout, root_out.stderr);
    if root_text.contains("cannot run as root") || root_text.contains("production builds") {
        return Err(format!(
            "EnvFix 无法执行：此镜像拒绝 adb root（{}）。Play Store 镜像不支持这条路。",
            root_text.trim()
        ));
    }
    wait_boot_completed_logged(sdk_path, &serial, 120, log_path)?;
    let build_cmd = magisk_root::env_build_cmd(guest_dir);
    magisk_root::adb_ok(
        sdk_path, &serial, &["shell", &build_cmd],
        std::time::Duration::from_secs(60), log_path, "EnvFix 构建 /data/adb/magisk",
    )?;
    magisk_root::log_line(log_path, "[step] EnvFix 环境已构建，冷启动再验证");
    let dev_now = store.get(&dev.id).unwrap_or_else(|| dev.clone());
    cold_start_with_ramdisk(
        sdk_path, store, emu_store, &dev_now, headless,
        patched, log_path, launch_proxy,
    )
}

/// After verification passes: enable Zygisk, cold start again,
/// re-probe, verify Zygisk value=1. Returns notes; Err means the
/// phone regressed and the caller must put it back to pending.
#[allow(clippy::too_many_arguments)]
fn finish_root_after_verified(
    sdk_path: &PathBuf,
    store: &DeviceStore,
    emu_store: &EmulatorStore,
    dev: &Device,
    headless: bool,
    patched: &PathBuf,
    log_path: &PathBuf,
    launch_proxy: Option<&str>,
    host_tmp: &PathBuf,
) -> Result<Vec<String>, String> {
    let mut notes: Vec<String> = Vec::new();
    let serial = format!("emulator-{}", dev.port);
    let zygisk_script = "magisk --sqlite \"INSERT OR REPLACE INTO settings (key,value) VALUES ('zygisk',1)\"";
    let _ = std::fs::create_dir_all(host_tmp);
    let zygisk_local = host_tmp.join("enable_zygisk.sh");
    let _ = std::fs::write(&zygisk_local, zygisk_script);
    let push_timeout = std::time::Duration::from_secs(120);
    let zygisk_remote = magisk_root::guest_script_path("laiyu_enable_zygisk", &magisk_root::unique_stamp());
    let zygisk_write = magisk_root::adb_ok(
        sdk_path, &serial,
        &["push", &zygisk_local.to_string_lossy(), &zygisk_remote],
        push_timeout, log_path, "推送 Zygisk 开启脚本",
    )
    .and_then(|_| {
        magisk_root::adb_ok(
            sdk_path, &serial,
            &["shell", &format!("su -c 'sh {}'", zygisk_remote)],
            std::time::Duration::from_secs(30), log_path, "开启 Zygisk",
        )
    });
    match zygisk_write {
        Ok(_) => {
            magisk_root::log_line(log_path, "[step] Zygisk 已写入开启，再次冷启动验证");
            let dev_now = store.get(&dev.id).unwrap_or_else(|| dev.clone());
            let (port2, class, _probes, _evidence) = cold_start_with_ramdisk(
                sdk_path, store, emu_store, &dev_now, headless,
                patched, log_path, launch_proxy,
            )?;
            if class != magisk_root::RootProbeClass::Verified {
                return Err(format!(
                    "开启 Zygisk 后的冷启动验证未通过（{}）：{}",
                    class.code(),
                    class.summary()
                ));
            }
            let serial3 = format!("emulator-{}", port2);
            let query = "magisk --sqlite \"SELECT value FROM settings WHERE key='zygisk'\"";
            let q_local = host_tmp.join("query_zygisk.sh");
            let _ = std::fs::write(&q_local, query);
            let query_remote = magisk_root::guest_script_path("laiyu_query_zygisk", &magisk_root::unique_stamp());
            let zygisk_on = magisk_root::adb_ok(
                sdk_path, &serial3,
                &["push", &q_local.to_string_lossy(), &query_remote],
                push_timeout, log_path, "推送 Zygisk 查询脚本",
            )
            .and_then(|_| {
                magisk_root::adb(
                    sdk_path, &serial3,
                    &["shell", &format!("su -c 'sh {}'", query_remote)],
                    std::time::Duration::from_secs(30), log_path,
                )
            })
            .map(|out| out.stdout.contains("value=1"))
            .unwrap_or(false);
            if zygisk_on {
                magisk_root::log_line(log_path, "[step] Zygisk 验证通过（value=1）");
                notes.push("Zygisk 已开启并验证".to_string());
            } else {
                notes.push(
                    "Zygisk 开启状态未能回读确认：安装 IMEI 模块时会自动再开启一次，装完重启即可"
                        .to_string(),
                );
            }
        }
        Err(e) => notes.push(format!(
            "自动开启 Zygisk 失败（{}）：安装 IMEI 模块时会自动开启，或在 Magisk App 设置里手动开启 Zygisk 后重启",
            e
        )),
    }
    Ok(notes)
}

/// Magisk Root state machine:
///   running device → verify asset/stock → patch in guest with the
///   official boot_patch.sh on a fake boot image → per-AVD patched
///   ramdisk → install Magisk App 30.6 → stop → cold start
///   `-ramdisk` → verify `magisk -v` → enable Zygisk → cold start
///   again → verify Magisk + Zygisk.
/// Every step is logged to `<device dir>/magisk-root.log`; any
/// failure is a Chinese error with the log tail.
#[tauri::command]
async fn root_with_magisk(
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    emu_store: tauri::State<'_, Arc<EmulatorStore>>,
    proxy_store: tauri::State<'_, Arc<ProxyStore>>,
    id: String,
) -> Result<String, String> {
    // beta.167: run off the main thread like Play install. As a
    // synchronous command this minutes-long flow froze the whole
    // window — the Magisk modal could not be closed and the UI
    // looked hung (user api34 report). Closing the modal now
    // never blocks or cancels the operation; the result modal
    // reopens when the flow finishes or fails.
    let (sdk_path, headless) = {
        let cfg = config.lock().unwrap();
        (
            PathBuf::from(cfg.sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?),
            cfg.default_headless,
        )
    };
    let store = store.inner().clone();
    let emu_store = emu_store.inner().clone();
    let proxy_store = proxy_store.inner().clone();
    match tauri::async_runtime::spawn_blocking(move || {
        root_with_magisk_inner(sdk_path, headless, &store, &emu_store, &proxy_store, id)
    })
    .await
    {
        Ok(result) => result,
        Err(e) => Err(format!(
            "Magisk Root 时内部错误（已拦截，未崩溃）：{}。请重试，仍失败请把这条发给开发者。",
            e
        )),
    }
}

/// beta.167: after Root verifies, apply the attached profile's
/// Model identity immediately (resetprop + identity module +
/// readback, beta.151 path) so About phone shows e.g. SM-A556B
/// instead of sdk_gphone64_x86_64 without a separate manual
/// 应用身份 step. Best-effort note, never fails the Root result.
fn apply_profile_model_note(
    sdk_path: &PathBuf,
    store: &DeviceStore,
    id: &str,
) -> Option<String> {
    let dev = store.get(id)?;
    if dev.port == 0 {
        return None;
    }
    let profile = dev.fingerprint_profile.as_ref().and_then(|name| {
        fingerprint::list_profiles(&paths::profiles_dir())
            .into_iter()
            .find(|p| &p.name == name)
    })?;
    let serial = format!("emulator-{}", dev.port);
    Some(format!(
        "Model 身份（{}）{}",
        profile.model,
        fingerprint::apply_model_identity(sdk_path, &serial, &profile)
    ))
}

/// Full patch flow, callable from resume for the one automatic
/// re-patch loop (beta.133). Phone must be running (patching
/// happens in the guest); always patches fresh from stock,
/// never reuses an existing patched file.
fn root_with_magisk_inner(
    sdk_path: PathBuf,
    headless: bool,
    store: &DeviceStore,
    emu_store: &EmulatorStore,
    proxy_store: &ProxyStore,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    if dev.status != "running" || dev.port == 0 {
        return Err(magisk_root::NOT_RUNNING_ERROR.into());
    }
    let avd_dir = store.devices_dir.join(&dev.id);
    let log_path = avd_dir.join(magisk_root::ROOT_LOG_NAME);
    let _ = std::fs::create_dir_all(&avd_dir);
    let _ = std::fs::write(
        &log_path,
        format!(
            "Magisk Root 日志（{}，Magisk {}）\nSDK: {}\n设备: {} ({})\n",
            chrono::Utc::now().to_rfc3339(),
            magisk_root::MAGISK_VERSION,
            sdk_path.display(),
            dev.display_name,
            dev.avd_name
        ),
    );
    let fail = |msg: String| -> String {
        magisk_root::log_line(&log_path, &format!("[失败] {}", msg));
        format!(
            "{}\n\n日志文件：{}\n日志尾部：\n{}",
            msg,
            log_path.display(),
            magisk_root::log_tail(&log_path, 30)
        )
    };

    let adb_path = sdk::get_adb_path(&sdk_path);
    if !adb_path.exists() {
        return Err(fail(format!(
            "找不到 adb：{}（请检查设置里的 SDK 路径，当前 {}）",
            adb_path.display(),
            sdk_path.display()
        )));
    }
    let serial = format!("emulator-{}", dev.port);

    // 1. Bundled Magisk 30.6 asset: exists + pinned SHA + version.
    let apk = match magisk_root::bundled_magisk_apk() {
        Some(p) => p,
        None => {
            return Err(fail(format!(
                "内置 Magisk 资产 {} 未找到（打包资源缺失），无法 Root",
                magisk_root::MAGISK_ASSET_NAME
            )))
        }
    };
    if let Err(e) = magisk_root::verify_magisk_asset(&apk) {
        return Err(fail(e));
    }
    magisk_root::log_line(
        &log_path,
        &format!(
            "[step] 内置 Magisk {} 资产校验通过：{}（SHA-256 {}）",
            magisk_root::MAGISK_VERSION,
            apk.display(),
            magisk_root::MAGISK_ASSET_SHA256
        ),
    );

    // 2. Stock ramdisk (read-only source; shared image untouched).
    let stock = match magisk_root::stock_ramdisk(&sdk_path, &avd_dir) {
        Ok(s) => s,
        Err(e) => return Err(fail(e)),
    };
    let mut notes: Vec<String> = Vec::new();
    if let Some(warning) = magisk_root::shared_image_warning(&stock) {
        magisk_root::log_line(&log_path, &format!("[警告] {}", warning));
        notes.push(warning);
    }
    let stock_sha256 = match magisk_root::file_sha256_hex(&stock.source) {
        Ok(h) => h,
        Err(e) => return Err(fail(e)),
    };
    let magic = match std::fs::read(&stock.source) {
        Ok(bytes) => bytes.into_iter().take(8).collect::<Vec<u8>>(),
        Err(e) => return Err(fail(format!("读取原版 ramdisk 失败：{}", e))),
    };
    let compression = match magisk_root::ramdisk_compression(&magic) {
        Ok(c) => c,
        Err(e) => return Err(fail(e)),
    };
    magisk_root::log_line(
        &log_path,
        &format!(
            "[step] 原版 ramdisk 来源 {}（SHA-256 {}，原版压缩 {:?}，补丁输出固定 gzip）；共享镜像 {} 不会被修改",
            stock.source.display(),
            stock_sha256,
            compression,
            stock.shared.display()
        ),
    );

    // 3. Guest must be booted; identify its ABI. beta.167:
    // wait for the post-boot identity re-apply thread too
    // (adb root/remount/resetprop), like Play install does —
    // patching a fresh API 34 phone raced that thread.
    if !wait_boot_identity_done(&id, 180) {
        return Err(fail(
            "手机身份自动恢复超过 3 分钟未完成，已停止 Magisk Root 以免冲突。稍后在手机运行中再次点击「Magisk Root」即可（不要先停机）。"
                .into(),
        ));
    }
    if let Err(e) = wait_boot_completed_logged(&sdk_path, &serial, 180, &log_path) {
        return Err(fail(e));
    }
    // Record the API level: API 34 and API 35 take the same
    // Magisk ramdisk route (beta.167); no API gate here.
    if let Ok(out) = magisk_root::adb(
        &sdk_path, &serial,
        &["shell", "getprop ro.build.version.sdk; getprop ro.build.type; getprop ro.build.version.release"],
        std::time::Duration::from_secs(20), &log_path,
    ) {
        magisk_root::log_line(
            &log_path,
            &format!("[step] 手机 Android API/类型/版本：{}", out.stdout.trim().replace('\n', " / ")),
        );
    }
    let abi_out = match magisk_root::adb_ok(
        &sdk_path,
        &serial,
        &["shell", "getprop", "ro.product.cpu.abi"],
        std::time::Duration::from_secs(20),
        &log_path,
        "读取手机 CPU 架构",
    ) {
        Ok(o) => o,
        Err(e) => return Err(fail(e)),
    };
    let guest_abi = abi_out.stdout.trim().to_string();
    magisk_root::log_line(&log_path, &format!("[step] 手机 ABI {}", guest_abi));

    // 4. Extract official patch assets on the host, push to guest.
    let host_tmp = std::env::temp_dir().join(format!(
        "laiyu-magisk-patch-{}-{}",
        dev.id,
        magisk_root::unique_stamp()
    ));
    let asset_names = match magisk_root::extract_patch_assets(&apk, &guest_abi, &host_tmp) {
        Ok(n) => n,
        Err(e) => return Err(fail(e)),
    };
    // beta.136: unique per-run guest dir. beta.135 aborted here:
    // the fixed dir held root-owned files from a previous run
    // and `rm -rf <dir>/*` answered Permission denied (exit 1)
    // before the gzip patch ever ran.
    let guest_dir = magisk_root::guest_patch_dir(&magisk_root::unique_stamp());
    magisk_root::log_line(
        &log_path,
        &format!("[step] 手机内补丁目录 {}（每次运行独立，旧目录清理失败不中止）", guest_dir),
    );
    let push_timeout = std::time::Duration::from_secs(120);
    let setup_cmd = magisk_root::guest_patch_setup_cmd(&guest_dir);
    if let Err(e) = magisk_root::adb_ok(
        &sdk_path, &serial, &["shell", &setup_cmd],
        std::time::Duration::from_secs(30), &log_path, "准备手机内补丁目录",
    ) {
        return Err(fail(e));
    }
    for name in &asset_names {
        let local = host_tmp.join(name);
        let remote = format!("{}/{}", guest_dir, name);
        if let Err(e) = magisk_root::adb_ok(
            &sdk_path, &serial,
            &["push", &local.to_string_lossy(), &remote],
            push_timeout, &log_path, &format!("推送 {}", name),
        ) {
            return Err(fail(e));
        }
    }
    // beta.137: merge concatenated cpio archives on the host
    // (generic + vendor) before patching; boot_patch.sh fed a
    // truncated first archive loses first_stage_ramdisk/fstab
    // and magiskinit silently abandons takeover (beta.136).
    let merged_cpio: Option<PathBuf> = match std::fs::read(&stock.source)
        .map_err(|e| e.to_string())
        .and_then(|bytes| match magisk_root::prepare_stock_cpio(&bytes, compression) {
            Some(r) => r.map(Some),
            None => Ok(None),
        }) {
        Ok(Some(m)) => {
            magisk_root::log_line(&log_path, &format!(
                "[step] 原版 ramdisk 归档审计：{} 段 cpio 归档合并为一段，{} 个条目，fstab.ranchu {}",
                m.archives, m.entries, if m.has_fstab_ranchu { "在" } else { "不在" }
            ));
            let local = host_tmp.join("stock-merged.cpio");
            match std::fs::write(&local, &m.bytes) {
                Ok(()) => Some(local),
                Err(e) => {
                    magisk_root::log_line(&log_path, &format!("[警告] 写合并 cpio 失败（{}），回退旧路径", e));
                    None
                }
            }
        }
        Ok(None) => {
            magisk_root::log_line(&log_path, "[step] 原版 ramdisk 格式走手机内解压路径（host 不合并）");
            None
        }
        Err(e) => {
            magisk_root::log_line(&log_path, &format!("[警告] host 合并 cpio 失败（{}），回退旧路径", e));
            None
        }
    };
    let (stock_local, stock_remote) = match &merged_cpio {
        Some(local) => (local.clone(), format!("{}/ramdisk.cpio", guest_dir)),
        None => (stock.source.clone(), format!("{}/stock-ramdisk.img", guest_dir)),
    };
    if let Err(e) = magisk_root::adb_ok(
        &sdk_path, &serial,
        &["push", &stock_local.to_string_lossy(), &stock_remote],
        push_timeout, &log_path, "推送原版 ramdisk 副本",
    ) {
        return Err(fail(e));
    }
    magisk_root::log_line(&log_path, "[step] Magisk 官方补丁资产与原版 ramdisk 副本已推送到手机");

    // 5. Phase A in guest: decompress + cpio status + size.
    let run_guest_script = |script: &str, name: &str, timeout_secs: u64| -> Result<magisk_root::Captured, String> {
        let local = host_tmp.join(name);
        std::fs::write(&local, script).map_err(|e| format!("写补丁脚本失败：{}", e))?;
        magisk_root::adb_ok(
            &sdk_path, &serial,
            &["push", &local.to_string_lossy(), &format!("{}/{}", guest_dir, name)],
            push_timeout, &log_path, "推送补丁脚本",
        )?;
        magisk_root::adb(
            &sdk_path, &serial,
            &["shell", &format!("sh {}/{}", guest_dir, name)],
            std::time::Duration::from_secs(timeout_secs), &log_path,
        )
    };
    let phase_a_script = if merged_cpio.is_some() {
        magisk_root::guest_phase_a_merged_script(&guest_dir)
    } else {
        magisk_root::guest_phase_a_script(compression, &guest_dir)
    };
    let phase_a = match run_guest_script(&phase_a_script, "phase_a.sh", 180) {
        Ok(o) => o,
        Err(e) => return Err(fail(e)),
    };
    if !phase_a.success {
        return Err(fail(format!(
            "手机内解压原版 ramdisk 失败（exit {:?}）：{}{}",
            phase_a.code, phase_a.stdout.trim(), phase_a.stderr.trim()
        )));
    }
    let cpio_status: i32 = magisk_root::parse_marker(&phase_a.stdout, "CPIO_STATUS=")
        .and_then(|v| v.parse().ok())
        .unwrap_or(-1);
    if cpio_status & 3 == 1 {
        return Err(fail(
            "原版 ramdisk 来源已经被 Magisk 改过（共享系统镜像可能被旧版 rootAVD 就地 patch，且没有可用的 .backup 原版）。\
             已中止，未修改任何文件。请先把系统镜像恢复原版（在 Android Studio 里重新安装该系统镜像，\
             或把 ramdisk.img.backup 复制覆盖 ramdisk.img），再重新点「Magisk Root」。"
                .into(),
        ));
    }
    if cpio_status & 3 == 2 {
        return Err(fail(
            "原版 ramdisk 被不受支持的工具改过，已中止。请把系统镜像恢复原版后再试。".into(),
        ));
    }
    let cpio_size: u64 = match magisk_root::parse_marker(&phase_a.stdout, "RAMDISK_CPIO_SIZE=")
        .and_then(|v| v.parse().ok())
    {
        Some(n) if n > 0 => n,
        _ => return Err(fail("未能读到解压后 ramdisk 的大小，补丁中止".into())),
    };

    // 6. Fake boot header (host-built) + phase B: official
    //    boot_patch.sh on the fake boot image, headless in guest.
    let header_path = host_tmp.join("fakebootheader.img");
    if let Err(e) = std::fs::write(&header_path, magisk_root::fake_boot_header(cpio_size)) {
        return Err(fail(format!("写 fake boot 头失败：{}", e)));
    }
    if let Err(e) = magisk_root::adb_ok(
        &sdk_path, &serial,
        &["push", &header_path.to_string_lossy(), &format!("{}/fakebootheader.img", guest_dir)],
        push_timeout, &log_path, "推送 fake boot 头",
    ) {
        return Err(fail(e));
    }
    magisk_root::log_line(
        &log_path,
        "[step] 在手机内运行 Magisk 官方 boot_patch.sh（fake boot image，无需手动操作）",
    );
    let phase_b = match run_guest_script(&magisk_root::guest_phase_b_script(&guest_dir), "phase_b.sh", 300) {
        Ok(o) => o,
        Err(e) => return Err(fail(e)),
    };
    if !phase_b.success || !phase_b.stdout.contains("PATCH_OK") {
        return Err(fail(format!(
            "手机内 Magisk 补丁失败（exit {:?}）。输出尾部：\n{}",
            phase_b.code,
            phase_b.stdout.lines().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n")
        )));
    }
    let patched_status: i32 = magisk_root::parse_marker(&phase_b.stdout, "PATCHED_CPIO_STATUS=")
        .and_then(|v| v.parse().ok())
        .unwrap_or(-1);
    if patched_status & 3 != 1 {
        return Err(fail(format!(
            "补丁后 ramdisk 的 Magisk 标记校验未通过（cpio test 状态 {}），已中止，未启用 Root",
            patched_status
        )));
    }

    // 6b. Content validation before pull-back (beta.133): cpio
    // manifest + .backup/.magisk config + init == magiskinit.
    let manifest = magisk_root::parse_manifest(&phase_b.stdout);
    let magisk_config = {
        let mut inside = false;
        let mut lines = Vec::new();
        for line in phase_b.stdout.lines() {
            match line.trim() {
                "MAGISK_CONFIG_BEGIN" => inside = true,
                "MAGISK_CONFIG_END" => break,
                t if inside => lines.push(t.to_string()),
                _ => {}
            }
        }
        lines.join("\n")
    };
    let parse_size = |marker: &str| {
        magisk_root::parse_marker(&phase_b.stdout, marker).and_then(|v| v.parse::<u64>().ok())
    };
    if let Err(e) = magisk_root::validate_patch_manifest(
        &manifest,
        &magisk_config,
        parse_size("PATCHED_INIT_SIZE="),
        parse_size("MAGISKINIT_SIZE="),
        Some(patched_status),
    ) {
        return Err(fail(e));
    }
    magisk_root::log_line(
        &log_path,
        &format!("[step] 补丁内容校验通过：cpio 清单 {} 项，init 已替换为 magiskinit，配置已对齐官方 AVD 三行（KEEPVERITY/KEEPFORCEENCRYPT/PREINITDEVICE）", manifest.len()),
    );
    // Loopback validation (beta.135): guest decompressed the
    // gzip output back to cpio; status + recursive manifest
    // must prove the pulled file is a readable patched ramdisk.
    let loopback_status: i32 = magisk_root::parse_marker(&phase_b.stdout, "LOOPBACK_CPIO_STATUS=")
        .and_then(|v| v.parse().ok())
        .unwrap_or(-1);
    let loopback_manifest = magisk_root::parse_manifest_block(
        &phase_b.stdout, "LOOPBACK_MANIFEST_BEGIN", "LOOPBACK_MANIFEST_END",
    );
    if loopback_status & 3 != 1 {
        return Err(fail(format!(
            "补丁 gzip 输出回环校验未通过（解压后 cpio test 状态 {}），已中止，未启用 Root",
            loopback_status
        )));
    }
    if let Err(e) = magisk_root::validate_patch_manifest(
        &loopback_manifest,
        &magisk_config,
        parse_size("PATCHED_INIT_SIZE="),
        parse_size("MAGISKINIT_SIZE="),
        Some(loopback_status),
    ) {
        return Err(fail(format!("补丁 gzip 输出回环清单校验未通过：{}", e)));
    }
    magisk_root::log_line(
        &log_path,
        &format!("[step] gzip 回环校验通过：解压后 cpio 状态 1，清单 {} 项", loopback_manifest.len()),
    );

    // 7. Pull the patched ramdisk into this device's own data dir.
    let patched = avd_dir.join(magisk_root::PATCHED_RAMDISK_NAME);
    let patched_tmp = avd_dir.join(format!("{}.tmp", magisk_root::PATCHED_RAMDISK_NAME));
    if let Err(e) = magisk_root::adb_ok(
        &sdk_path, &serial,
        &["pull", &format!("{}/patched-ramdisk.img", guest_dir), &patched_tmp.to_string_lossy()],
        push_timeout, &log_path, "拉回补丁后的 ramdisk",
    ) {
        return Err(fail(e));
    }
    // Host gzip magic check (beta.135): pulled file must be
    // the gzip output phase B produced (1f 8b), nothing else.
    match std::fs::read(&patched_tmp) {
        Ok(bytes) if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b => {}
        Ok(bytes) => {
            let _ = std::fs::remove_file(&patched_tmp);
            return Err(fail(format!(
                "拉回的补丁 ramdisk 不是 gzip 格式（文件头 {}），已中止，未启用 Root",
                bytes.iter().take(4).map(|b| format!("{:02x}", b)).collect::<String>()
            )));
        }
        Err(e) => return Err(fail(format!("读取拉回的补丁 ramdisk 失败：{}", e))),
    }
    let patched_sha256 = match magisk_root::file_sha256_hex(&patched_tmp) {
        Ok(h) => h,
        Err(e) => return Err(fail(e)),
    };
    if patched_sha256 == stock_sha256 {
        let _ = std::fs::remove_file(&patched_tmp);
        return Err(fail(
            "补丁后的 ramdisk 与原版完全相同（哈希未变），说明补丁没有真正打上，已中止，未启用 Root".into(),
        ));
    }
    if let Err(e) = std::fs::rename(&patched_tmp, &patched) {
        return Err(fail(format!("保存补丁 ramdisk 失败：{}", e)));
    }
    // Provenance sidecar (beta.133): without it the file is of
    // unknown origin and a later resume re-patches instead of
    // reusing it.
    let provenance = magisk_root::PatchProvenance {
        magisk_version: magisk_root::MAGISK_VERSION.to_string(),
        stock_sha256: stock_sha256.clone(),
        patched_sha256: patched_sha256.clone(),
        patched_size: std::fs::metadata(&patched).map(|m| m.len()).unwrap_or(0),
        cpio_status: patched_status,
        created_at: chrono::Utc::now().to_rfc3339(),
        format: magisk_root::PATCHED_RAMDISK_FORMAT.to_string(),
        manifest: manifest.clone(),
    };
    let meta_path = avd_dir.join(magisk_root::PATCHED_RAMDISK_META_NAME);
    if let Err(e) = std::fs::write(&meta_path, provenance.to_text()) {
        return Err(fail(format!("写补丁出处记录失败：{}", e)));
    }
    // Honest state (beta.132): patched != verified. Pending
    // until cold-start probes pass; pending launches still carry
    // the patched ramdisk so additional setup can complete.
    store.set_magisk_state(
        &id,
        device::MAGISK_STATE_PENDING,
        Some("补丁已生成，正在冷启动验证…".to_string()),
    );
    magisk_root::log_line(
        &log_path,
        &format!(
            "[step] 补丁 ramdisk（gzip）已保存到本机数据目录 {}（SHA-256 {}），状态=待验证",
            patched.display(),
            patched_sha256
        ),
    );

    // 8. Install the matching Magisk App 30.6 (core/app same
    //    version; no in-app update dance). beta.138: uninstall
    //    first — beta.137 evidence showed a corrupted base.apk
    //    (EOCD not found) that install -r could not repair.
    let _ = magisk_root::adb(
        &sdk_path, &serial,
        &["shell", "pm", "uninstall", "com.topjohnwu.magisk"],
        std::time::Duration::from_secs(60), &log_path,
    );
    match magisk_root::adb(
        &sdk_path, &serial,
        &["install", "-r", &apk.to_string_lossy()],
        std::time::Duration::from_secs(180), &log_path,
    ) {
        Ok(out) if out.success && out.stdout.contains("Success") => {
            magisk_root::log_line(&log_path, "[step] Magisk App 30.6 已安装");
        }
        Ok(out) => notes.push(format!(
            "Magisk App 30.6 安装未确认成功（{}），冷启动后如桌面没有 Magisk 图标，请点「安装 Magisk 应用」补装",
            out.stdout.trim()
        )),
        Err(e) => notes.push(format!("Magisk App 30.6 安装失败（{}），可稍后点「安装 Magisk 应用」补装", e)),
    }

    // 8b. beta.137: pre-seed Magisk env before cold start.
    let _ = preseed_magisk_env(&sdk_path, &serial, &guest_dir, &log_path);

    // 9. Cold start with -ramdisk + probe classification.
    let patched_size = std::fs::metadata(&patched).map(|m| m.len()).ok();
    let dev_now = store.get(&id).unwrap_or_else(|| dev.clone());
    let device_dir = store.devices_dir.join(&dev.id);
    let launch_proxy =
        set_proxy::launch_proxy_url(&id, proxy_store.get(&id).as_ref(), Some(&device_dir));
    let (_port, mut class, mut probes, mut evidence) = match cold_start_with_ramdisk(
        &sdk_path, &store, &emu_store, &dev_now, headless,
        &patched, &log_path, launch_proxy.as_deref(),
    ) {
        Ok(v) => v,
        Err(e) => return Err(fail(e)),
    };
    // EnvFix fallback (beta.135): only when boot evidence in
    // THIS run shows magiskinit ran and abandoned takeover on
    // a userdebug (google_apis) image. Bypassed evidence does
    // NOT EnvFix — that verdict goes to the user for the
    // in-place-overwrite decision (separate confirmation).
    if class == magisk_root::RootProbeClass::CoreAbsent {
        if let Some(ev) = &evidence {
            if ev.envfix_applicable() {
                let dev_now = store.get(&id).unwrap_or_else(|| dev.clone());
                match env_fix_and_reprobe(
                    &sdk_path, &store, &emu_store, &dev_now, headless,
                    &patched, &log_path, launch_proxy.as_deref(), &guest_dir,
                ) {
                    Ok((_p2, c2, pr2, ev2)) => {
                        notes.push("已自动执行 EnvFix（adb root 构建 /data/adb/magisk 环境）并冷启动再验证".to_string());
                        class = c2;
                        probes = pr2;
                        evidence = ev2;
                    }
                    Err(e) => {
                        magisk_root::log_line(&log_path, &format!("[EnvFix 失败] {}", e));
                        notes.push(format!("EnvFix 未能完成：{}", e));
                    }
                }
            } else if ev.verdict() == magisk_root::BootEvidenceVerdict::RamdiskBypassed {
                notes.push(
                    "开机证据判读为补丁 ramdisk 被模拟器绕过（回退共享原版）。下一步可选把补丁就地写入共享 ramdisk.img（会影响同镜像所有手机），这需要你单独确认，本版不自动做。".to_string(),
                );
            }
        }
    }
    let summary = magisk_root::root_summary_block(
        &format!("本次新打补丁（PATCH_OK，{}）", provenance.describe()),
        true,
        Some(patched_status),
        patched_size,
        Some(&patched_sha256),
        &patched,
        &class,
        Some(&probes),
        evidence.as_ref(),
    );
    magisk_root::log_line(&log_path, &summary);

    if class == magisk_root::RootProbeClass::AdditionalSetupPending {
        // Pause, don't fail: one clear instruction, resume button
        // continues without re-patching.
        store.set_magisk_state(
            &id,
            device::MAGISK_STATE_PENDING,
            Some(class.summary()),
        );
        let _ = std::fs::remove_dir_all(&host_tmp);
        return Ok(format!(
            "{}\n\n⚠ 还差一步：{}\n\n补丁文件已保存在 {}，状态为「待验证」。完成附加设置后点「继续验证 Magisk Root」即可，不需要重新打补丁。\n日志文件：{}",
            summary,
            class.summary(),
            patched.display(),
            log_path.display()
        ));
    }
    if class != magisk_root::RootProbeClass::Verified {
        store.set_magisk_state(
            &id,
            device::MAGISK_STATE_PENDING,
            Some(class.summary()),
        );
        return Err(fail(format!(
            "{}\n\n{}{}",
            summary,
            class.summary(),
            if notes.is_empty() {
                String::new()
            } else {
                format!("\n\n注意：\n{}", notes.join("\n"))
            }
        )));
    }
    magisk_root::log_line(
        &log_path,
        &format!("[step] 冷启动验证通过：Magisk {}", magisk_root::MAGISK_VERSION),
    );

    // 10. Enable Zygisk, cold start again, verify Magisk + Zygisk.
    let dev_now = store.get(&id).unwrap_or_else(|| dev.clone());
    match finish_root_after_verified(
        &sdk_path, &store, &emu_store, &dev_now, headless,
        &patched, &log_path, launch_proxy.as_deref(), &host_tmp,
    ) {
        Ok(zygisk_notes) => notes.extend(zygisk_notes),
        Err(e) => {
            store.set_magisk_state(
                &id,
                device::MAGISK_STATE_PENDING,
                Some(e.clone()),
            );
            return Err(fail(format!("{}\n\n{}", summary, e)));
        }
    }

    // beta.167: Model identity right after Root verifies
    // (SM-A556B etc. instead of sdk_gphone64_x86_64).
    if let Some(note) = apply_profile_model_note(&sdk_path, store, &id) {
        magisk_root::log_line(&log_path, &format!("[step] {}", note));
        notes.push(note);
    }
    // Only now — verification passed — may the UI claim Root.
    store.set_magisk_state(&id, device::MAGISK_STATE_VERIFIED, None);
    let _ = std::fs::remove_dir_all(&host_tmp);
    magisk_root::log_line(&log_path, "[成功] Magisk Root 完成并验证通过");
    Ok(format!(
        "{}\n\nMagisk Root 成功 ✓（已验证：冷启动后 su 可用，Magisk {}）\n\n\
         • Root 只对这台手机生效，补丁保存在 {}\n\
         • 只在从 LaiyuPhone 启动时生效；用 Android Studio 等外部方式启动没有 Root\n\
         • 共享系统镜像未被修改，其他手机不受影响\n\
         • 不需要再在 Magisk App 里更新版本（核心与 App 都是 {}）\n\
         • 接下来：应用身份 → 安装/更新 IMEI 模块 → 重启手机，设置里显示自定义 IMEI\n\
         • 日志文件：{}{}",
        summary,
        magisk_root::MAGISK_VERSION,
        patched.display(),
        magisk_root::MAGISK_VERSION,
        log_path.display(),
        if notes.is_empty() {
            String::new()
        } else {
            format!("\n\n注意：\n{}", notes.join("\n"))
        }
    ))
}

/// 「继续验证 Magisk Root」 (beta.133, no dead loop):
///   probe current state -> verified/additional(daemon-only)/
///   denied/wrong-version handled honestly;
///   core_absent -> force cold start with the patched ramdisk ->
///   probe again -> still core_absent (or patched file of unknown
///   provenance, e.g. beta.131/132 without sidecar) -> ONE
///   automatic re-patch from stock via root_with_magisk_inner
///   (fresh patch + cold start + verify). Never instructs
///   additional setup without daemon evidence.
#[tauri::command]
async fn resume_magisk_verification(
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    emu_store: tauri::State<'_, Arc<EmulatorStore>>,
    proxy_store: tauri::State<'_, Arc<ProxyStore>>,
    id: String,
) -> Result<String, String> {
    // beta.167: off the main thread (see root_with_magisk) so
    // the modal stays closable and the UI never freezes.
    let config = config.inner().clone();
    let store = store.inner().clone();
    let emu_store = emu_store.inner().clone();
    let proxy_store = proxy_store.inner().clone();
    match tauri::async_runtime::spawn_blocking(move || {
        resume_magisk_verification_inner(&config, &store, &emu_store, &proxy_store, id)
    })
    .await
    {
        Ok(result) => result,
        Err(e) => Err(format!(
            "继续验证 Magisk Root 时内部错误（已拦截，未崩溃）：{}。请重试，仍失败请把这条发给开发者。",
            e
        )),
    }
}

fn resume_magisk_verification_inner(
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    emu_store: &Arc<EmulatorStore>,
    proxy_store: &Arc<ProxyStore>,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    let (sdk_path, headless) = {
        let cfg = config.lock().unwrap();
        (
            PathBuf::from(cfg.sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?),
            cfg.default_headless,
        )
    };
    let avd_dir = store.devices_dir.join(&dev.id);
    let patched = avd_dir.join(magisk_root::PATCHED_RAMDISK_NAME);
    if !patched.exists() {
        return Err(
            "这台手机没有补丁文件（ramdisk-magisk.img 不存在），无法继续验证。请先启动手机点「Magisk Root」打补丁。"
                .to_string(),
        );
    }
    let log_path = avd_dir.join(magisk_root::ROOT_LOG_NAME);
    magisk_root::log_line(
        &log_path,
        &format!(
            "\n[继续验证] {} 设备 {} ({})",
            chrono::Utc::now().to_rfc3339(),
            dev.display_name,
            dev.avd_name
        ),
    );
    let fail = |msg: String| -> String {
        magisk_root::log_line(&log_path, &format!("[失败] {}", msg));
        format!(
            "{}\n\n日志文件：{}\n日志尾部：\n{}",
            msg,
            log_path.display(),
            magisk_root::log_tail(&log_path, 30)
        )
    };
    let launch_proxy =
        set_proxy::launch_proxy_url(&id, proxy_store.get(&id).as_ref(), Some(&avd_dir));

    // Provenance gate: unknown/invalid -> automatic re-patch.
    let meta_path = avd_dir.join(magisk_root::PATCHED_RAMDISK_META_NAME);
    let provenance = magisk_root::validate_reusable_patch(&patched, &meta_path);
    let (origin, provenance_ok) = match &provenance {
        Ok(prov) => (format!("复用已有补丁文件（{}）", prov.describe()), true),
        Err(reason) => (format!("已有补丁文件不可复用：{}", reason), false),
    };
    magisk_root::log_line(&log_path, &format!("[step] {}", origin));

    // Probe current running state first.
    let running = dev.status == "running" && dev.port != 0;
    let mut evidence: Option<magisk_root::BootEvidence> = None;
    let (mut class, mut probes, mut cold_started) = if running {
        let serial = format!("emulator-{}", dev.port);
        match wait_boot_completed_logged(&sdk_path, &serial, 120, &log_path) {
            Ok(()) => {
                let (c, pr) = probe_root(&sdk_path, &serial, &log_path);
                (c, Some(pr), false)
            }
            Err(_) => (magisk_root::RootProbeClass::CoreAbsent, None, false),
        }
    } else {
        (magisk_root::RootProbeClass::CoreAbsent, None, false)
    };

    if class == magisk_root::RootProbeClass::CoreAbsent {
        if provenance_ok || !running {
            // Force cold start with the patched ramdisk, then probe.
            // (Stopped + unknown provenance also cold-starts once so
            // the guest is running for the re-patch below.)
            let dev_now = store.get(&id).unwrap_or_else(|| dev.clone());
            match cold_start_with_ramdisk(
                &sdk_path, &store, &emu_store, &dev_now, headless,
                &patched, &log_path, launch_proxy.as_deref(),
            ) {
                Ok((_, c, pr, ev)) => {
                    class = c;
                    probes = Some(pr);
                    evidence = ev;
                    cold_started = true;
                }
                Err(e) => return Err(fail(e)),
            }
        }
        if class == magisk_root::RootProbeClass::CoreAbsent {
            // Still no daemon: ONE automatic re-patch from stock.
            // Phone is running here (probed or cold-started above).
            magisk_root::log_line(
                &log_path,
                "[step] 核心缺席，自动从原版 ramdisk 重新打补丁（不复用旧补丁文件，只循环一轮）",
            );
            return root_with_magisk_inner(
                sdk_path, headless, &store, &emu_store, &proxy_store, id,
            )
            .map(|msg| format!("已自动重新打补丁并冷启动验证。\n\n{}", msg));
        }
    }

    let patched_sha256 = magisk_root::file_sha256_hex(&patched).ok();
    let patched_size = std::fs::metadata(&patched).map(|m| m.len()).ok();
    let summary = magisk_root::root_summary_block(
        &origin,
        cold_started,
        provenance.as_ref().ok().map(|p| p.cpio_status),
        patched_size,
        patched_sha256.as_deref(),
        &patched,
        &class,
        probes.as_ref(),
        evidence.as_ref(),
    );
    magisk_root::log_line(&log_path, &summary);

    if class == magisk_root::RootProbeClass::AdditionalSetupPending {
        store.set_magisk_state(&id, device::MAGISK_STATE_PENDING, Some(class.summary()));
        return Ok(format!(
            "{}\n\n⚠ 还差一步：{}\n\n完成后再点「继续验证 Magisk Root」（不需要重新打补丁）。\n日志文件：{}",
            summary,
            class.summary(),
            log_path.display()
        ));
    }
    if class != magisk_root::RootProbeClass::Verified {
        store.set_magisk_state(&id, device::MAGISK_STATE_PENDING, Some(class.summary()));
        return Err(fail(format!("{}\n\n{}", summary, class.summary())));
    }

    let host_tmp = std::env::temp_dir().join(format!(
        "laiyu-magisk-resume-{}-{}",
        dev.id,
        magisk_root::unique_stamp()
    ));
    let dev_now = store.get(&id).unwrap_or_else(|| dev.clone());
    let notes = match finish_root_after_verified(
        &sdk_path, &store, &emu_store, &dev_now, headless,
        &patched, &log_path, launch_proxy.as_deref(), &host_tmp,
    ) {
        Ok(n) => n,
        Err(e) => {
            store.set_magisk_state(&id, device::MAGISK_STATE_PENDING, Some(e.clone()));
            return Err(fail(format!("{}\n\n{}", summary, e)));
        }
    };
    // beta.167: Model identity right after verification.
    let mut notes = notes;
    if let Some(note) = apply_profile_model_note(&sdk_path, store, &id) {
        magisk_root::log_line(&log_path, &format!("[step] {}", note));
        notes.push(note);
    }
    store.set_magisk_state(&id, device::MAGISK_STATE_VERIFIED, None);
    let _ = std::fs::remove_dir_all(&host_tmp);
    magisk_root::log_line(&log_path, "[成功] 继续验证通过，Magisk Root 已确认");
    Ok(format!(
        "{}\n\nMagisk Root 验证通过 ✓（Magisk {}，su 可用）\n日志文件：{}{}",
        summary,
        magisk_root::MAGISK_VERSION,
        log_path.display(),
        if notes.is_empty() {
            String::new()
        } else {
            format!("\n\n注意：\n{}", notes.join("\n"))
        }
    ))
}

/// Revoke Magisk Root for this device: future LaiyuPhone launches
/// boot the stock ramdisk (no `-ramdisk` argument). The patched
/// file is kept (never silently deleted), so re-rooting is one
/// click; delete `ramdisk-magisk.img` manually to reclaim space.
#[tauri::command]
fn remove_magisk_root(
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    if !dev.magisk_root_enabled
        && dev.magisk_root_state != device::MAGISK_STATE_PENDING
    {
        return Ok("这台手机当前没有启用 Magisk Root，无需移除。".into());
    }
    store.set_magisk_root(&id, false);
    let patched = store
        .devices_dir
        .join(&dev.id)
        .join(magisk_root::PATCHED_RAMDISK_NAME);
    Ok(format!(
        "已移除这台手机的 Magisk Root：下次从 LaiyuPhone 启动将使用原版 ramdisk（无 Root）。{}\n\
         补丁文件保留在 {}（未删除），重新点「Magisk Root」即可恢复；不需要时可手动删除该文件。",
        if dev.status == "running" {
            "当前这次运行仍带 Root，停止再启动后才完全移除。"
        } else {
            ""
        },
        patched.display()
    ))
}

// ── Root hiding (Magisk denylist) ──

/// Hide Magisk root from the Google detection surface + target apps via the
/// Magisk denylist. Requires a running, Magisk-rooted device.
#[tauri::command]
fn hide_root(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
    packages: Vec<String>,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("Device must be running to configure root hiding".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    let serial = format!("emulator-{}", dev.port);
    adb_bridge::hide_root_core(&sdk_path, &serial, &packages)
}

// ── Custom IMEI module (Magisk/Zygisk) ──

/// Honest status of the custom-IMEI chain: Magisk? Zygisk enabled?
/// module installed/version? property value? telephony-reported IMEI?
#[tauri::command]
fn imei_module_status(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<imei_module::ImeiModuleStatus, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("请先启动手机再查看 IMEI 模块状态".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    let serial = format!("emulator-{}", dev.port);
    Ok(imei_module::status(&sdk_path, &serial))
}

/// Install/update the bundled Laiyu IMEI module (enables Zygisk,
/// pushes laiyu-imei.zip, installs directly into
/// /data/adb/modules/laiyu_imei + sync; beta.143, no modules_update
/// staging). Reboot required for Zygisk injection.
#[tauri::command]
fn install_imei_module(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("请先启动手机再安装 IMEI 模块".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    let serial = format!("emulator-{}", dev.port);
    imei_module::install(&sdk_path, &serial)
}

// ── Play Store one-click install (beta.147) ──

/// Install the Play Store into a running google_apis phone, or open
/// it when already present. Downloads Google's official
/// google_apis_playstore android-35 x86_64 image zip on click
/// (hash-pinned, cached, resumable), extracts the product and
/// system_ext partition slices, pushes them one at a time and runs
/// the hash-verifying guest script as root after a host-side
/// `adb root` + `adb remount`. Every stage reports progress and
/// every failure names its stage with the raw error tail — beta.149
/// failures reached the user blank (guest FAIL went to stdout,
/// which the old shell() discarded on non-zero exit). See
/// play_store.rs for why a plain adb install cannot work.
#[tauri::command]
async fn install_play_store(
    app: tauri::AppHandle,
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    // Run the minutes-long download/hash/push off the main thread:
    // as a synchronous command it froze the window and looked like
    // a crash. A panic inside becomes a shown error, not a crash.
    let config = config.inner().clone();
    let store = store.inner().clone();
    match tauri::async_runtime::spawn_blocking(move || {
        install_play_store_blocking(&app, &config, &store, id)
    })
    .await
    {
        Ok(result) => result,
        Err(e) => Err(format!(
            "安装 Play 商店时内部错误（已拦截，未崩溃）：{}。请重试，仍失败请把这条发给开发者。",
            e
        )),
    }
}

/// Automatic phone restart for Play install (beta.151): GUEST
/// reboot (`adb reboot`), deliberately NOT the per-phone cold
/// restart. Evidence 2026-12-23: after a manual cold restart the
/// verity demand repeated verbatim — disable-verity state lives
/// in the writable-system/vbmeta copy the emulator holds for
/// this session and a cold stop/start discards it, while a
/// guest reboot keeps the same emulator process (serial, port,
/// launch proxy, patched ramdisk all unchanged) so verity-off
/// and the remount overlay survive. Then wait boot_completed
/// and re-apply identity (the cold-start boot thread does not
/// run for a guest reboot; gsm.* props do not survive it).
/// Every failure names its stage; nothing hangs.
fn auto_restart_phone(
    progress: &dyn Fn(&str, &str),
    store: &Arc<DeviceStore>,
    id: &str,
    sdk_path: &PathBuf,
    serial: &str,
) -> Result<(), String> {
    adb_bridge::adb_reboot(sdk_path, serial).map_err(|e| {
        play_store::stage_err(
            play_store::STAGE_AUTO_RESTART,
            &format!(
                "自动重启手机失败（adb reboot）：{}。镜像已缓存，稍后再次点击「安装 Play 商店」会继续（不用重新下载）。",
                play_store::tail_lines(&e, 5)
            ),
        )
    })?;
    progress(
        play_store::STAGE_WAIT_BOOT,
        "等待手机开机完成（最长 5 分钟）…",
    );
    // Give adbd a moment to drop before polling, so a stale
    // boot_completed=1 from before the reboot cannot pass.
    std::thread::sleep(std::time::Duration::from_secs(5));
    if !wait_boot_completed(sdk_path, serial, play_store::BOOT_TIMEOUT_SECS) {
        return Err(play_store::boot_timeout_err(play_store::BOOT_TIMEOUT_SECS));
    }
    progress(
        play_store::STAGE_WAIT_BOOT,
        "手机已开机，恢复身份（型号/IMEI/号码/SIM）…",
    );
    if let Some(dev) = store.get(id) {
        let profile = dev.fingerprint_profile.as_ref().and_then(|name| {
            fingerprint::list_profiles(&paths::profiles_dir())
                .into_iter()
                .find(|p| &p.name == name)
        });
        reapply_identity_after_boot(
            sdk_path,
            serial,
            profile.as_ref(),
            dev.identity.as_ref(),
        );
    }
    Ok(())
}

fn install_play_store_blocking(
    app: &tauri::AppHandle,
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    id: String,
) -> Result<String, String> {
    use tauri::Emitter;
    let progress = |stage: &str, detail: &str| {
        let _ = app.emit(
            "play-store-progress",
            format!("【{}】{}", stage, detail),
        );
    };
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    if dev.status != "running" || dev.port == 0 {
        return Err(play_store::stage_err(
            "检查",
            "请先启动手机，再安装 Play 商店",
        ));
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?
    );
    // Guest-reboot auto-restart keeps the same serial.
    let serial = format!("emulator-{}", dev.port);
    let shell = |serial: &str, cmd: &str| {
        adb_bridge::shell(&sdk_path, serial, cmd).unwrap_or_default()
    };

    // ── Stage: 检查 ──
    progress("检查", "确认手机镜像与空间…");
    // Connection preflight: the serial is emulator-<console port>;
    // ports outside 5554-5585 (seen in the wild: 5613) still work,
    // but a stale port record makes every later adb call fail with
    // empty output and a misleading reason. Name it here instead.
    if !adb_bridge::wait_ready(&sdk_path, &serial, 10) {
        return Err(play_store::stage_err("检查", &format!(
            "无法通过 adb 连接这台手机（serial {}）。请确认手机已启动完成，必要时点顶部「重启」后再试。adb devices 输出：\n{}",
            serial,
            adb_bridge::devices(&sdk_path).trim()
        )));
    }
    // If the phone just started, its post-boot identity re-apply
    // (adb root/remount/resetprop) must finish before we touch
    // adb root/remount ourselves.
    if !wait_boot_identity_done(&id, 180) {
        return Err(play_store::stage_err(
            play_store::STAGE_WAIT_BOOT,
            "手机身份自动恢复超过 3 分钟未完成，已停止以免冲突。稍后再次点击「安装 Play 商店」即可。",
        ));
    }
    let vending = play_store::classify_vending(&shell(&serial, "pm path com.android.vending"));
    let abi = shell(&serial, "getprop ro.product.cpu.abi");
    let sdk = shell(&serial, "getprop ro.build.version.sdk");
    let gms_present = shell(&serial, "pm path com.google.android.gms").contains("package:");
    match play_store::decide(&vending, &abi, &sdk, gms_present) {
        play_store::PlayDecision::OpenExisting => {
            // beta.159: fix the Use-password black screen before
            // opening (WebView/renderer/keyguard/PIN), then open.
            let fix_summary = apply_play_sign_in_fix(&sdk_path, &serial);
            let _ = shell(&serial, "monkey -p com.android.vending -c android.intent.category.LAUNCHER 1");
            return Ok(format!(
                "Play 商店已安装，已为你打开。{}\n登录走到 Verify your purchases 时点 Use password，应出现密码/PIN 输入框；若仍黑屏，点「Play 登录黑屏修复/诊断」把诊断截图发给开发者。",
                fix_summary
            ));
        }
        play_store::PlayDecision::UnsupportedAbi => {
            return Err(play_store::stage_err("检查", &format!(
                "这台手机的架构是 {}，一键安装 Play 商店目前只支持 x86_64（不宣称支持 ARM）。",
                abi.trim()
            )));
        }
        play_store::PlayDecision::UnsupportedSdk => {
            return Err(play_store::stage_err("检查", &format!(
                "这台手机是 Android API {}，一键安装 Play 商店目前只支持 Android 14（API 34）与 Android 15（API 35）的 google_apis 镜像。",
                sdk.trim()
            )));
        }
        play_store::PlayDecision::NoPlayServices => {
            return Err(play_store::stage_err("检查",
                "这台手机没有 Google Play 服务，不是 google_apis 镜像，无法一键安装 Play 商店。请用 google_apis（或 google_apis_playstore）镜像建手机。"));
        }
        play_store::PlayDecision::Install => {}
    }
    // beta.167: version-aware official image (API 34 ext4 /
    // API 35 erofs); decide() already proved it exists.
    let image = play_store::image_for_sdk(&sdk).ok_or_else(|| {
        play_store::stage_err("检查", "无法为这台手机的 Android 版本选择 Play 镜像。")
    })?;
    progress("检查", &format!("这台手机是 {}，使用对应官方 Play 镜像…", image.label));
    // beta.152: the systemless module route needs Magisk (the
    // writable-system overlay route is dead on this image).
    if !fingerprint::has_magisk_retry(&sdk_path, &serial) {
        return Err(play_store::stage_err("检查",
            "这台手机还没有 Root（Magisk），无法安装 Play 商店。请先点「Root」完成 Magisk Root，再点「安装 Play 商店」。"));
    }
    // Guest /data must hold the largest slice plus headroom; check
    // before downloading 1.7 GB, not after a failed push.
    let df_out = shell(&serial, "df -k /data");
    if let Some(free) = play_store::parse_df_avail_bytes(&df_out) {
        if free < image.guest_free_needed() {
            return Err(play_store::stage_err("检查", &format!(
                "手机数据盘可用空间不足：可用 {:.2} GB，需要至少 {:.2} GB（临时存放分区镜像与 Play 模块）。请清理手机应用数据或用更大容量重建手机后再试。df 输出：\n{}",
                free as f64 / 1e9,
                image.guest_free_needed() as f64 / 1e9,
                df_out.trim()
            )));
        }
    }

    // ── Stage: 下载 / 校验 (cached zip reused, .part resumed) ──
    let cache = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("laiyu-playstore");
    std::fs::create_dir_all(&cache)
        .map_err(|e| play_store::stage_err("下载", &format!("创建缓存目录失败：{}", e)))?;
    // beta.147-149 left a whole extracted system.img in the cache;
    // reclaim its ~2.1 GB before the disk-space preflight.
    let _ = std::fs::remove_file(cache.join("system.img"));
    let zip_path = cache.join(image.zip_name);
    let zip_ok = zip_path.exists()
        && std::fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0)
            == image.zip_size
        && play_store::sha256_file_hex(&zip_path)
            .map(|h| h == image.zip_sha256)
            .unwrap_or(false);
    if !zip_ok {
        let part = cache.join(format!("{}.part", image.zip_name));
        // Host disk preflight: remaining download + both slices.
        let part_size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let slices_total: u64 = image.slices.iter().map(|s| s.size).sum();
        let needed = image.zip_size
            .saturating_sub(part_size.min(image.zip_size))
            + slices_total
            + 200 * 1024 * 1024;
        if let Some(free) = play_store::free_space_bytes(&cache) {
            if free < needed {
                return Err(play_store::stage_err("下载", &format!(
                    "电脑磁盘空间不足：缓存目录 {} 所在盘可用 {:.2} GB，需要约 {:.2} GB。请清理磁盘后再试。",
                    cache.display(),
                    free as f64 / 1e9,
                    needed as f64 / 1e9
                )));
            }
        }
        progress("下载", &format!("下载 Google 官方 Play 镜像 {}（约 {:.1} GB，支持断点续传）…", image.label, image.zip_size as f64 / 1e9));
        // curl ignores the Windows system proxy; pass it explicitly
        // when no proxy env vars are set (common Clash/v2ray setup).
        let proxy = if std::env::var("https_proxy").is_ok()
            || std::env::var("HTTPS_PROXY").is_ok()
            || std::env::var("all_proxy").is_ok()
        {
            None
        } else {
            windows_system_proxy()
        };
        let mut last_err = String::new();
        let mut downloaded = false;
        for attempt in 1..=5 {
            let cur = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
            let resume = match play_store::download_plan(cur, image.zip_size) {
                play_store::DownloadPlan::Fresh => false,
                play_store::DownloadPlan::ResumeFrom(n) => {
                    progress("下载", &format!(
                        "断点续传（已下载 {:.2} GB，第 {} 次尝试）…",
                        n as f64 / 1e9, attempt
                    ));
                    true
                }
                play_store::DownloadPlan::DiscardOversize => {
                    let _ = std::fs::remove_file(&part);
                    false
                }
            };
            let mut cmd = sdk::new_command(std::path::Path::new("curl"));
            cmd.args([
                "-L", "--fail",
                "--connect-timeout", "30",
                "--speed-limit", "1024", "--speed-time", "60",
            ]);
            if resume {
                cmd.args(["-C", "-"]);
            }
            if let Some(p) = &proxy {
                cmd.args(["--proxy", p]);
            }
            let out = cmd
                .args(["-o", &part.to_string_lossy(), image.zip_url])
                .output();
            match out {
                Ok(o) if o.status.success() => {
                    downloaded = true;
                    break;
                }
                Ok(o) => {
                    last_err = play_store::tail_lines(
                        &format!(
                            "{}{}",
                            String::from_utf8_lossy(&o.stdout),
                            String::from_utf8_lossy(&o.stderr)
                        ),
                        5,
                    );
                }
                Err(e) => {
                    last_err = format!("无法运行 curl：{}", e);
                    break;
                }
            }
        }
        if !downloaded {
            let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
            return Err(play_store::stage_err("下载", &format!(
                "下载 Google 官方 Play 镜像失败（已保留断点 {:.2} GB，再次点击会续传{}）：\n{}",
                have as f64 / 1e9,
                if proxy.is_some() { "；已使用 Windows 系统代理" } else { "；未检测到系统代理，如需代理请先开启系统代理" },
                last_err
            )));
        }
        progress("校验", "校验镜像大小与 SHA-256…");
        let size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let hash = play_store::sha256_file_hex(&part)
            .map_err(|e| play_store::stage_err("校验", &e))?;
        if size != image.zip_size || hash != image.zip_sha256 {
            let _ = std::fs::remove_file(&part);
            return Err(play_store::stage_err("校验", &format!(
                "Play 镜像校验失败（大小 {}，SHA-256 {}），已删除下载文件，未对手机做任何修改。请重新点击下载。",
                size, hash
            )));
        }
        std::fs::rename(&part, &zip_path)
            .map_err(|e| play_store::stage_err("校验", &format!("保存 Play 镜像失败：{}", e)))?;
    } else {
        progress("下载", "使用已缓存的 Play 镜像（哈希已校验）");
    }

    // ── Stage: 解压 (stream only the two partition slices) ──
    progress("解压", "提取 product / system_ext 分区…");
    let slice_paths: Vec<PathBuf> = image.slices
        .iter()
        .map(|s| cache.join(format!("{}-{}.img", s.part, image.sdk)))
        .collect();
    {
        let file = std::fs::File::open(&zip_path)
            .map_err(|e| play_store::stage_err("解压", &format!("打开 Play 镜像 zip 失败：{}", e)))?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| play_store::stage_err("解压", &format!("读取 Play 镜像 zip 失败：{}", e)))?;
        let mut entry = archive
            .by_name("x86_64/system.img")
            .map_err(|e| play_store::stage_err("解压", &format!("Play 镜像 zip 里没有 x86_64/system.img：{}", e)))?;
        let mut outs: Vec<std::fs::File> = Vec::new();
        for p in &slice_paths {
            outs.push(std::fs::File::create(p).map_err(|e| {
                play_store::stage_err("解压", &format!("创建 {} 失败：{}", p.display(), e))
            })?);
        }
        let mut writers: Vec<&mut dyn std::io::Write> = outs
            .iter_mut()
            .map(|f| f as &mut dyn std::io::Write)
            .collect();
        play_store::extract_slices(&mut entry, &image.slices, &mut writers)
            .map_err(|e| play_store::stage_err("解压", &format!("提取分区失败（磁盘空间不足？）：{}", e)))?;
    }
    for (slice, path) in image.slices.iter().zip(slice_paths.iter()) {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if size != slice.size {
            return Err(play_store::stage_err("解压", &format!(
                "{} 分区大小不对（{}，应为 {}），镜像布局可能已变化，未对手机做任何修改。",
                slice.part, size, slice.size
            )));
        }
        let mut head = vec![0u8; 2048];
        use std::io::Read as _;
        let read = std::fs::File::open(path)
            .and_then(|mut f| f.read(&mut head))
            .unwrap_or(0);
        if !play_store::fs_magic_ok(image, &head[..read]) {
            return Err(play_store::stage_err("解压", &format!(
                "{} 分区不是预期的 {} 文件系统（魔数不匹配），镜像布局可能已变化，未对手机做任何修改。",
                slice.part, image.fs_type
            )));
        }
    }

    // ── Stages: 推送 + 写入 (beta.152 Magisk systemless module) ──
    // The five delta files are assembled into a Magisk module and
    // direct-installed into /data/adb/modules/laiyu_playstore
    // (IMEI-module pattern). No verity/remount/overlay: that route
    // failed on the real device (overlay No space left, verity
    // enforcing, partitions Permission denied).
    progress("写入", "组装 Play 模块（Magisk systemless，不动系统分区）…");
    let script_path = cache.join("playstore.sh");
    std::fs::write(&script_path, play_store::guest_script(image))
        .map_err(|e| play_store::stage_err("推送", &format!("写安装脚本失败：{}", e)))?;
    let _ = shell(&serial, &format!("mkdir -p {}", play_store::GUEST_DIR));
    adb_bridge::push(
        &sdk_path, &serial,
        &script_path.to_string_lossy(),
        &format!("{}/playstore.sh", play_store::GUEST_DIR),
    )
    .map_err(|e| play_store::stage_err("推送", &format!("推送安装脚本失败：{}", e)))?;

    // Run the guest script via Magisk su, keeping full output:
    // failures name their stage with the raw tail (never blank).
    let run_root = |arg: &str| -> (bool, String) {
        let cmd = format!("sh {}/playstore.sh {}", play_store::GUEST_DIR, arg);
        match adb_bridge::su_shell(&sdk_path, &serial, &cmd) {
            Ok(out) => {
                let ok = out.contains("OK:") || out.contains("play    ");
                (ok, out)
            }
            Err(e) => (false, format!("[Magisk su 执行失败] {}", e)),
        }
    };
    let mut install_log = String::new();
    let (ok, out) = run_root("prepare");
    install_log.push_str(&format!("--- prepare ---\n{}\n", out.trim()));
    if !ok {
        return Err(play_store::stage_err("写入", &format!(
            "准备 Play 模块目录失败：\n{}",
            play_store::tail_lines(&install_log, 20)
        )));
    }
    for (slice, path) in image.slices.iter().zip(slice_paths.iter()) {
        progress("推送", &format!(
            "推送 {} 分区（{:.2} GB）到手机…",
            slice.part,
            slice.size as f64 / 1e9
        ));
        let guest_img = format!("{}/{}.img", play_store::GUEST_DIR, slice.part);
        if let Err(e) = adb_bridge::push(
            &sdk_path, &serial, &path.to_string_lossy(), &guest_img,
        ) {
            let _ = shell(&serial, &format!("rm -f {}", guest_img));
            return Err(play_store::stage_err("推送", &format!(
                "推送 {} 分区失败（手机数据盘空间不足？）：\n{}",
                slice.part,
                play_store::tail_lines(&e, 5)
            )));
        }
        progress("写入", &format!("校验哈希并复制 {} 文件进 Play 模块…", slice.part));
        let (ok, out) = run_root(&format!("install-{}", slice.part));
        install_log.push_str(&format!("--- {} ---\n{}\n", slice.part, out.trim()));
        let _ = shell(&serial, &format!("rm -f {}", guest_img));
        if !ok || !out.contains(&format!("OK: installed {}", slice.part)) {
            return Err(play_store::stage_err("写入", &format!(
                "{} 文件复制进 Play 模块失败：\n{}",
                slice.part,
                play_store::tail_lines(&install_log, 30)
            )));
        }
    }

    // ── Stage: 装入模块 + 校验 ──
    progress("写入", "装入 Magisk 模块目录并落盘（sync）…");
    let (ok, out) = run_root("finalize");
    install_log.push_str(&format!("--- finalize ---\n{}\n", out.trim()));
    if !ok || !out.contains("OK: module installed") {
        return Err(play_store::stage_err("写入", &format!(
            "Play 模块装入 {} 失败：\n{}",
            play_store::MODULE_DIR,
            play_store::tail_lines(&install_log, 30)
        )));
    }
    progress("校验", "复查模块内 5 个文件与占位应用…");
    let (_ok, status_out) = run_root("status");
    let play_lines = status_out.matches("play    system/").count();
    if play_lines != image.files.len() || !status_out.contains("hidden  /product/app/LicenseChecker") {
        return Err(play_store::stage_err("校验", &format!(
            "Play 模块已装入但状态校验不完整（play 文件 {}/{}），已停止自动重启。请把这条发给开发者：\n{}\n写入输出：\n{}",
            play_lines, image.files.len(),
            status_out.trim(),
            play_store::tail_lines(&install_log, 20)
        )));
    }
    // One automatic guest reboot so Magisk magic-mounts the module
    // and the store icon appears; identity is re-applied inside.
    progress(
        play_store::STAGE_AUTO_RESTART,
        "Play 模块已装入，自动重启手机让 Play 商店生效…",
    );
    auto_restart_phone(&progress, store, &id, &sdk_path, &serial)?;
    progress("校验", "重启后复查 Play 商店…");
    let pm_after = shell(&serial, "pm path com.android.vending");
    if play_store::classify_vending(&pm_after) == play_store::VendingState::Installed {
        let version = shell(
            &serial,
            "dumpsys package com.android.vending | grep -m1 versionName",
        );
        let _ = shell(&serial, "pm enable com.android.vending");
        // beta.159: sign-in black-screen fix before first open.
        let fix_summary = apply_play_sign_in_fix(&sdk_path, &serial);
        let _ = shell(&serial, "monkey -p com.android.vending -c android.intent.category.LAUNCHER 1");
        Ok(format!(
            "Play 商店已安装（{}，Magisk 模块，5 个文件哈希校验通过{}），手机已自动重启，图标应已出现在应用列表，已为你打开。{} 注意：这台手机未经 Play Protect 认证，登录若被拒，需把 GSF ID 注册到 google.com/android/uncertified 后再重启登录；Play Integrity 校验大概率不通过。",
            image.label,
            if version.trim().is_empty() {
                String::new()
            } else {
                format!("，{}", version.trim())
            },
            fix_summary
        ))
    } else {
        Err(play_store::stage_err("校验", &format!(
            "Play 模块已装入并自动重启，但重启后仍未检测到 Play 商店（pm path 输出：{}）。请把这条发给开发者。写入输出：\n{}",
            pm_after.trim(),
            play_store::tail_lines(&install_log, 20)
        )))
    }
}

/// beta.159 Play sign-in black-screen fix runner: run every guest
/// command, log each result, return the Chinese summary. See
/// play_store::sign_in_fix_commands for the why. Never fatal.
fn apply_play_sign_in_fix(sdk_path: &PathBuf, serial: &str) -> String {
    // beta.166: 关闭锁屏PIN marker — user cleared the PIN on
    // purpose (Play verification-skip route); do not re-set
    // PIN 1234 or re-enable the lockscreen on boot.
    let pin_cleared = adb_bridge::shell(
        sdk_path,
        serial,
        &format!("settings get global {}", play_store::LOCK_PIN_CLEARED_MARKER),
    )
    .map(|v| v.trim() == "1")
    .unwrap_or(false);
    // beta.169: Google app always disabled (beta.168 Gmail-
    // aware re-enable regressed: repeated "Google keeps
    // stopping", Gmail still crashed). Marker-aware lock
    // commands re-assert lockscreen disabled when cleared.
    let mut webview_selected = false;
    // beta.171: Velvet enabled only when official overlay
    // hash-verified active; otherwise stays disabled.
    let sdk = adb_bridge::shell(sdk_path, serial, "getprop ro.build.version.sdk")
        .unwrap_or_default();
    let velvet_official = velvet_official_active(
        sdk_path, serial, play_store::image_for_sdk(&sdk));
    let mut fix_commands = play_store::sign_in_fix_commands(pin_cleared);
    fix_commands.extend(play_store::velvet_fix_commands(velvet_official));
    for cmd in fix_commands {
        let (ok, out) = adb_bridge::shell_full(sdk_path, serial, &cmd)
            .unwrap_or((false, String::new()));
        eprintln!(
            "[Play登录修复] {} -> ok={} {}",
            cmd,
            ok,
            play_store::tail_lines(&out, 2).replace('\n', " | ")
        );
        if cmd.contains("set-webview-implementation") && ok {
            webview_selected = true;
        }
    }
    // Read back the selected WebView provider for the summary.
    let wv = adb_bridge::shell(sdk_path, serial, "dumpsys webviewupdate")
        .unwrap_or_default();
    if wv.contains("Current WebView package") || wv.contains("com.google.android.webview")
        || wv.contains("com.android.webview")
    {
        webview_selected = true;
    }
    let pin = if pin_cleared {
        // beta.169: if a fallback PIN 1234 was restored by any
        // path (e.g. fingerprint enroll in older builds) while
        // the cleared marker is on, clear it again (verified
        // only, never guess) so Play verification stays gone.
        let (ok, out) = adb_bridge::shell_full(
            sdk_path, serial, &play_store::pin_verify_command(),
        ).unwrap_or((false, String::new()));
        if play_store::classify_pin_verify(ok, &out) {
            eprintln!("[Play登录修复] marker=1 但 PIN 1234 已恢复，清除之");
            let _ = adb_bridge::shell_full(
                sdk_path, serial,
                &format!("locksettings clear --old {}", play_store::FALLBACK_LOCK_PIN),
            );
            for cmd in play_store::lock_cleared_guard_commands() {
                let _ = adb_bridge::shell_full(sdk_path, serial, &cmd);
            }
        }
        play_store::PinOutcome::ClearedByUser
    } else {
        ensure_fallback_pin(sdk_path, serial)
    };
    let summary = play_store::sign_in_fix_summary(&pin, webview_selected, velvet_official);
    eprintln!("[Play登录修复] {}", summary);
    summary
}

/// beta.160 verify-first fallback PIN. Proof rules: verify
/// --old 1234 success = PIN is 1234; set attempts each followed
/// by verify; Existing only when dumpsys lock_settings states a
/// real credential type; otherwise Failed with raw outputs.
/// (beta.159 read set-pin failure text as "credential exists"
/// when the user had never set one — 1234 was never set and the
/// Play prompt had nothing to verify.)
fn ensure_fallback_pin(sdk_path: &PathBuf, serial: &str) -> play_store::PinOutcome {
    let verify = |sdk_path: &PathBuf, serial: &str| -> (bool, String) {
        let (ok, out) = adb_bridge::shell_full(
            sdk_path,
            serial,
            &play_store::pin_verify_command(),
        )
        .unwrap_or((false, String::new()));
        (play_store::classify_pin_verify(ok, &out), out)
    };
    let (already, _) = verify(sdk_path, serial);
    if already {
        eprintln!("[Play登录修复] 锁屏 PIN 已校验为 {}", play_store::FALLBACK_LOCK_PIN);
        return play_store::PinOutcome::AlreadyFallback;
    }
    let mut raws: Vec<String> = Vec::new();
    for cmd in play_store::pin_set_attempt_commands() {
        let (ok, out) = adb_bridge::shell_full(sdk_path, serial, &cmd)
            .unwrap_or((false, String::new()));
        eprintln!(
            "[Play登录修复] {} -> ok={} {}",
            cmd,
            ok,
            play_store::tail_lines(&out, 2).replace('\n', " | ")
        );
        if !out.trim().is_empty() {
            raws.push(format!("{} => {}", cmd, play_store::tail_lines(&out, 2).replace('\n', " | ")));
        }
        let (verified, _) = verify(sdk_path, serial);
        if verified {
            eprintln!("[Play登录修复] 锁屏 PIN {} 已设置并校验通过", play_store::FALLBACK_LOCK_PIN);
            return play_store::PinOutcome::SetByUs;
        }
    }
    let dump = adb_bridge::shell(sdk_path, serial, "dumpsys lock_settings")
        .unwrap_or_default();
    if let Some(t) = play_store::parse_credential_type(&dump) {
        if !play_store::credential_type_is_none(&t) {
            eprintln!("[Play登录修复] lock_settings credentialType={}，已有自设凭据，未改动", t);
            return play_store::PinOutcome::Existing;
        }
        raws.push(format!("credentialType={}", t));
    }
    play_store::PinOutcome::Failed(raws.join("；"))
}

/// beta.159 diagnostics button: apply the sign-in fix, then
/// capture focus activity / WebView state / lockscreen state /
/// filtered logcat, write it to the device log file and return
/// it for the UI card — a recurrence becomes evidence.
#[tauri::command]
async fn play_sign_in_diagnostics(
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let config = config.inner().clone();
    let store = store.inner().clone();
    match tauri::async_runtime::spawn_blocking(move || {
        play_sign_in_diagnostics_blocking(&config, &store, &id)
    })
    .await
    {
        Ok(result) => result,
        Err(e) => Err(format!("Play 登录诊断内部错误（已拦截）：{}", e)),
    }
}

fn play_sign_in_diagnostics_blocking(
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    id: &str,
) -> Result<String, String> {
    let dev = store.get(id).ok_or("未找到这台手机")?;
    if dev.status != "running" || dev.port == 0 {
        return Err("请先启动手机，再点「Play 登录黑屏修复/诊断」".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?
    );
    let serial = format!("emulator-{}", dev.port);
    if !adb_bridge::wait_ready(&sdk_path, &serial, 10) {
        return Err(format!(
            "无法通过 adb 连接这台手机（serial {}），请确认手机已启动完成。",
            serial
        ));
    }
    // beta.160: capture the black-screen scene BEFORE applying
    // the fix — the fix force-stops vending, and beta.159's
    // diagnostic therefore only saw the launcher (user log
    // 2026-12-25: SheetUiBuilderHostActivity was top until the
    // diagnostic itself killed it). Best captured while the
    // black screen is actually showing.
    let mut scene = String::new();
    // beta.165: key findings for the summary dialog; the full
    // scene dump below goes only to play-signin-diagnostics.log.
    let mut diag_focus = String::new();
    let mut diag_secure: Option<bool> = None;
    let mut diag_windows = String::new();
    scene.push_str("\n\n=== 黑屏现场快照（修复前抓取，未 force-stop 任何应用）===\n");
    for cmd in play_store::diagnostics_commands() {
        let out = adb_bridge::shell(&sdk_path, &serial, cmd).unwrap_or_default();
        let shown = if cmd.starts_with("logcat") {
            play_store::filter_sign_in_logcat(&out, 60)
        } else if cmd == "dumpsys window windows" {
            diag_windows = out.clone();
            // beta.160: full dump is huge; report the FLAG_SECURE
            // verdict for the focused window + its block lines.
            diag_secure = play_store::parse_focused_window_secure(&out);
            let verdict = match diag_secure {
                Some(true) => "当前焦点窗口带 FLAG_SECURE（安全窗口）：投屏黑屏是 Android 规则，页面本身正常，用自动输入 PIN 或模拟器窗口过。".to_string(),
                Some(false) => "当前焦点窗口不带 FLAG_SECURE：若此时投屏仍黑屏，不是安全窗口原因，请发这份诊断。".to_string(),
                None => "未能从 dumpsys window 解析焦点窗口 FLAG_SECURE（格式未知），见下方焦点行。".to_string(),
            };
            let focus_lines: Vec<&str> = out
                .lines()
                .filter(|l| {
                    l.contains("mCurrentFocus")
                        || l.contains("mFocusedApp")
                        || l.trim_start().starts_with("Window #")
                        || l.contains("mAttrs=")
                })
                .collect();
            format!("{}\n{}", verdict, play_store::tail_lines(&focus_lines.join("\n"), 40))
        } else if cmd.contains("mCurrentFocus") || cmd.contains("topResumedActivity") {
            match play_store::parse_focus_activity(&out) {
                Some(f) => {
                    if diag_focus.is_empty() {
                        diag_focus = f.clone();
                    }
                    format!("当前焦点 Activity：{}\n{}", f, out.trim())
                }
                None => out.trim().to_string(),
            }
        } else {
            play_store::tail_lines(&out, 25)
        };
        scene.push_str(&format!("\n--- {} ---\n{}\n", cmd, shown.trim()));
    }
    // beta.165: prompt never launched (transparent stuck
    // SheetUiBuilderHostActivity, no credential window — user
    // log 2026-12-26): recover instead of only diagnosing.
    // Dismiss sheet + clear Play cache, and re-register the
    // lock PIN (clear only after verify proves 1234 current;
    // apply_play_sign_in_fix below sets it again) so the
    // device-credential prompt can launch next tap.
    let stuck = play_store::prompt_not_launched(&diag_focus, &diag_windows);
    if stuck {
        eprintln!("[Play诊断] 密码窗未拉起（卡住的透明 Sheet），执行恢复");
        for cmd in play_store::stuck_sheet_recovery_commands() {
            let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial, &cmd)
                .unwrap_or((false, String::new()));
            eprintln!("[Play诊断] {} -> ok={} {}", cmd, ok, play_store::tail_lines(&out, 1));
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        let (ok, out) = adb_bridge::shell_full(
            &sdk_path,
            &serial,
            &play_store::pin_verify_command(),
        )
        .unwrap_or((false, String::new()));
        if play_store::classify_pin_verify(ok, &out) {
            let (ok, out) = adb_bridge::shell_full(
                &sdk_path,
                &serial,
                &play_store::pin_reregister_clear_command(),
            )
            .unwrap_or((false, String::new()));
            eprintln!("[Play诊断] PIN 重注册 clear -> ok={} {}", ok, play_store::tail_lines(&out, 1));
        }
    }
    let summary = apply_play_sign_in_fix(&sdk_path, &serial);
    let mut report = String::new();
    report.push_str(&summary);
    report.push_str("\n\n");
    report.push_str(&play_store::gpu_hint(&dev.perf.gpu_mode));
    report.push_str("\n\n");
    report.push_str(&play_store::secure_window_guidance());
    report.push_str("\n\n下一步：点「指纹验证」自动录入模拟器指纹（录入页投屏黑屏是安全窗口规则，全程自动、无需看见页面），再回 Play 选 Use biometrics 并点「指纹验证」完成；Use password 要的是谷歌账号密码（不是锁屏 PIN），可点「用模拟器窗口打开」输入。若仍黑屏，保持页面别返回，再点本诊断按钮抓现场。\n");
    report.push_str(&scene);
    // Persist the FULL report next to the device (beta.165:
    // full dump in the file only).
    let device_dir = store.devices_dir.join(id);
    let _ = std::fs::create_dir_all(&device_dir);
    let log_path = device_dir.join("play-signin-diagnostics.log");
    let written = std::fs::write(&log_path, &report).is_ok();
    // beta.165: dialog gets a short summary (key findings),
    // never the artd/dumpsys/logcat dump.
    Ok(play_store::diagnostics_summary(
        &diag_focus,
        diag_secure,
        stuck,
        &summary,
        &if written {
            log_path.display().to_string()
        } else {
            format!("{}（写入失败）", log_path.display())
        },
    ))
}

/// beta.170 Gmail flash-exit repair + diagnostics. Root cause:
/// system /product/app/PrebuiltGmail is debug-signed and GMS
/// rejects it (debug cert rejected); Play reinstall cannot
/// replace the system copy. Order: (1) Magisk overlay of the
/// official-signed PrebuiltGmail from Google's pinned
/// google_apis_playstore image (cache reuse / resumable
/// download, hash pin per API, not bundled) at the same system
/// path, clearing any /data/app update layer first, reboot and
/// verify module hash == pin + pm path/version + logcat free of
/// debug-cert rejection + Gmail foreground; (2) automatic
/// fallback: debloat .replace + pm uninstall --user 0, reboot,
/// install official APK as user app, verify inbox foreground.
/// Google app stays disabled, Play/GMS caches never cleared,
/// lock-cleared guard re-applied after every reboot, DNS
/// (exact beta.158) untouched. Full evidence to
/// gmail-diagnostics.log.
#[tauri::command]
async fn gmail_repair_diagnostics(
    app: tauri::AppHandle,
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let config = config.inner().clone();
    let store = store.inner().clone();
    match tauri::async_runtime::spawn_blocking(move || {
        gmail_repair_diagnostics_blocking(&app, &config, &store, &id)
    })
    .await
    {
        Ok(result) => result,
        Err(e) => Err(format!("Gmail 修复内部错误（已拦截）：{}", e)),
    }
}

/// Lock-cleared guard (beta.169), re-applied after each reboot
/// in the Gmail flow: never restore PIN / lockscreen.
fn gmail_lock_guard(sdk_path: &PathBuf, serial: &str, report: &mut String) {
    let sh = |cmd: &str| adb_bridge::shell(sdk_path, serial, cmd).unwrap_or_default();
    let pin_cleared = sh(&format!(
        "settings get global {}", play_store::LOCK_PIN_CLEARED_MARKER
    )).trim() == "1";
    report.push_str(&format!("\n[锁屏守卫] laiyu_lock_pin_cleared={}\n", pin_cleared));
    if pin_cleared {
        let (ok, out) = adb_bridge::shell_full(
            sdk_path, serial, &play_store::pin_verify_command(),
        ).unwrap_or((false, String::new()));
        if play_store::classify_pin_verify(ok, &out) {
            report.push_str("[锁屏守卫] PIN 1234 已被恢复，清除之\n");
            let _ = adb_bridge::shell_full(sdk_path, serial,
                &format!("locksettings clear --old {}", play_store::FALLBACK_LOCK_PIN));
        }
        for cmd in play_store::lock_cleared_guard_commands() {
            let _ = adb_bridge::shell_full(sdk_path, serial, &cmd);
        }
    }
}

fn gmail_run_cmds(
    sdk_path: &PathBuf, serial: &str, cmds: Vec<String>, report: &mut String,
) {
    for cmd in cmds {
        let (ok, out) = adb_bridge::shell_full(sdk_path, serial, &cmd)
            .unwrap_or((false, String::new()));
        eprintln!("[Gmail修复] {} -> ok={}", cmd, ok);
        report.push_str(&format!(
            "\n[修复] {} -> ok={} {}\n",
            cmd, ok, play_store::tail_lines(&out, 2).replace('\n', " | ")
        ));
    }
}

fn gmail_launch_and_check(
    sdk_path: &PathBuf, serial: &str, report: &mut String,
) -> play_store::GmailLaunch {
    let _ = adb_bridge::shell_full(sdk_path, serial, &play_store::gmail_launch_command());
    std::thread::sleep(std::time::Duration::from_millis(3500));
    let sh = |cmd: &str| adb_bridge::shell(sdk_path, serial, cmd).unwrap_or_default();
    let top = sh("dumpsys activity activities | grep -E 'topResumedActivity|ResumedActivity'");
    let pid = sh(&format!("pidof {}", play_store::GMAIL_PACKAGE));
    report.push_str(&format!(
        "\n[启动校验] top={} pid={}\n",
        play_store::tail_lines(&top, 3).replace('\n', " | "),
        pid.trim()
    ));
    play_store::gmail_launch_verdict(&top, &pid)
}

/// beta.171: is the official-signed Velvet overlay active at
/// the system path? Hash of the mounted /product apk equals
/// the pin only when the Magisk overlay (or a native
/// playstore image) provides the official copy.
fn velvet_official_active(
    sdk_path: &PathBuf, serial: &str, image: Option<&play_store::PlayImage>,
) -> bool {
    let Some(img) = image else { return false };
    let out = adb_bridge::shell(sdk_path, serial,
        "sha256sum /product/priv-app/Velvet/Velvet.apk 2>/dev/null | cut -d' ' -f1")
        .unwrap_or_default();
    out.trim() == img.velvet_apk.1
}

/// beta.171: enable Velvet, launch it, verify foreground +
/// logcat free of debug-cert rejection / FATAL for its
/// package. On any failure re-disable it so the "Google
/// keeps stopping" dialog cannot return. Returns kept-enabled.
fn velvet_verify_and_enable(
    sdk_path: &PathBuf, serial: &str, report: &mut String,
) -> bool {
    let sh = |cmd: &str| adb_bridge::shell(sdk_path, serial, cmd).unwrap_or_default();
    let _ = adb_bridge::shell_full(sdk_path, serial,
        &format!("pm enable {}", play_store::GOOGLE_APP_PACKAGE));
    let _ = adb_bridge::shell_full(sdk_path, serial,
        &format!("pm clear --cache-only {}", play_store::GOOGLE_APP_PACKAGE));
    let _ = adb_bridge::shell_full(sdk_path, serial, "logcat -c");
    let _ = adb_bridge::shell_full(sdk_path, serial,
        &play_store::velvet_launch_command());
    std::thread::sleep(std::time::Duration::from_millis(3500));
    let top = sh("dumpsys activity activities | grep -E 'topResumedActivity|ResumedActivity'");
    let pid = sh(&format!("pidof {}", play_store::GOOGLE_APP_PACKAGE));
    let verdict = play_store::package_launch_verdict(
        &top, &pid, play_store::GOOGLE_APP_PACKAGE);
    let logcat = sh("logcat -d -t 800");
    let rejected = play_store::logcat_debug_cert_rejected_for(
        &logcat, play_store::GOOGLE_APP_PACKAGE);
    let fatal = play_store::logcat_fatal_for(
        &logcat, play_store::GOOGLE_APP_PACKAGE);
    let cert = sh(&format!(
        "dumpsys package {} | grep -E -m4 'versionName|enabled=|codePath|signatures'",
        play_store::GOOGLE_APP_PACKAGE));
    report.push_str(&format!(
        "\n[Velvet校验] verdict={:?} pid={} debug_cert_rejected={} fatal={}\n{}\n",
        verdict, pid.trim(), rejected, fatal, cert.trim()));
    let ok = verdict == play_store::GmailLaunch::Resumed && !rejected && !fatal;
    if !ok {
        report.push_str("[Velvet校验] 未通过，恢复禁用 Google 应用（不弹崩溃窗）\n");
        gmail_run_cmds(sdk_path, serial,
            play_store::velvet_fix_commands(false), report);
    }
    ok
}

/// Cached official image zip (same cache as Play install):
/// reuse hash-verified cache, else resumable download.
fn ensure_official_image_zip(
    image: &play_store::PlayImage,
    progress: &dyn Fn(&str, &str),
) -> Result<PathBuf, String> {
    let cache = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("laiyu-playstore");
    std::fs::create_dir_all(&cache)
        .map_err(|e| play_store::stage_err("下载", &format!("创建缓存目录失败：{}", e)))?;
    let zip_path = cache.join(image.zip_name);
    let zip_ok = zip_path.exists()
        && std::fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0) == image.zip_size
        && play_store::sha256_file_hex(&zip_path)
            .map(|h| h == image.zip_sha256).unwrap_or(false);
    if zip_ok {
        progress("下载", "使用已缓存的 Google 官方镜像（哈希已校验，不重复下载）");
        return Ok(zip_path);
    }
    let part = cache.join(format!("{}.part", image.zip_name));
    let part_size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let product_size = image.slices.iter()
        .find(|s| s.part == "product").map(|s| s.size).unwrap_or(0);
    let needed = image.zip_size.saturating_sub(part_size.min(image.zip_size))
        + product_size + 200 * 1024 * 1024;
    if let Some(free) = play_store::free_space_bytes(&cache) {
        if free < needed {
            return Err(play_store::stage_err("下载", &format!(
                "电脑磁盘空间不足：缓存目录 {} 所在盘可用 {:.2} GB，需要约 {:.2} GB。请清理磁盘后再试。",
                cache.display(), free as f64 / 1e9, needed as f64 / 1e9
            )));
        }
    }
    progress("下载", &format!(
        "下载 Google 官方镜像 {}（约 {:.1} GB，支持断点续传；只取官方签名 Gmail，不打包进安装包）…",
        image.label, image.zip_size as f64 / 1e9
    ));
    let proxy = if std::env::var("https_proxy").is_ok()
        || std::env::var("HTTPS_PROXY").is_ok()
        || std::env::var("all_proxy").is_ok() {
        None
    } else {
        windows_system_proxy()
    };
    let mut last_err = String::new();
    let mut downloaded = false;
    for attempt in 1..=5 {
        let cur = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let resume = match play_store::download_plan(cur, image.zip_size) {
            play_store::DownloadPlan::Fresh => false,
            play_store::DownloadPlan::ResumeFrom(n) => {
                progress("下载", &format!(
                    "断点续传（已下载 {:.2} GB，第 {} 次尝试）…", n as f64 / 1e9, attempt));
                true
            }
            play_store::DownloadPlan::DiscardOversize => {
                let _ = std::fs::remove_file(&part);
                false
            }
        };
        let mut cmd = sdk::new_command(std::path::Path::new("curl"));
        cmd.args(["-L", "--fail", "--connect-timeout", "30",
                  "--speed-limit", "1024", "--speed-time", "60"]);
        if resume { cmd.args(["-C", "-"]); }
        if let Some(p) = &proxy { cmd.args(["--proxy", p]); }
        match cmd.args(["-o", &part.to_string_lossy(), image.zip_url]).output() {
            Ok(o) if o.status.success() => { downloaded = true; break; }
            Ok(o) => {
                last_err = play_store::tail_lines(&format!(
                    "{}{}", String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)), 5);
            }
            Err(e) => { last_err = format!("无法运行 curl：{}", e); break; }
        }
    }
    if !downloaded {
        let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        return Err(play_store::stage_err("下载", &format!(
            "下载 Google 官方镜像失败（已保留断点 {:.2} GB，再次点击会续传{}）：\n{}",
            have as f64 / 1e9,
            if proxy.is_some() { "；已使用 Windows 系统代理" }
            else { "；未检测到系统代理，如需代理请先开启系统代理" },
            last_err
        )));
    }
    progress("校验", "校验镜像大小与 SHA-256…");
    let size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let hash = play_store::sha256_file_hex(&part)
        .map_err(|e| play_store::stage_err("校验", &e))?;
    if size != image.zip_size || hash != image.zip_sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(play_store::stage_err("校验", &format!(
            "官方镜像校验失败（大小 {}，SHA-256 {}），已删除下载文件，未对手机做任何修改。请重新点击。",
            size, hash
        )));
    }
    std::fs::rename(&part, &zip_path)
        .map_err(|e| play_store::stage_err("校验", &format!("保存官方镜像失败：{}", e)))?;
    Ok(zip_path)
}

/// Extract only the product slice (holds PrebuiltGmail).
fn extract_product_slice(
    image: &play_store::PlayImage, zip_path: &PathBuf,
) -> Result<PathBuf, String> {
    let cache = zip_path.parent().map(|p| p.to_path_buf())
        .unwrap_or_else(std::env::temp_dir);
    let slice = image.slices.iter().find(|s| s.part == "product")
        .ok_or_else(|| play_store::stage_err("解压", "镜像定义缺少 product 分区"))?;
    let out_path = cache.join(format!("product-{}.img", image.sdk));
    {
        let file = std::fs::File::open(zip_path)
            .map_err(|e| play_store::stage_err("解压", &format!("打开官方镜像 zip 失败：{}", e)))?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| play_store::stage_err("解压", &format!("读取官方镜像 zip 失败：{}", e)))?;
        let mut entry = archive.by_name("x86_64/system.img")
            .map_err(|e| play_store::stage_err("解压", &format!("官方镜像 zip 里没有 x86_64/system.img：{}", e)))?;
        let mut out = std::fs::File::create(&out_path)
            .map_err(|e| play_store::stage_err("解压", &format!("创建 {} 失败：{}", out_path.display(), e)))?;
        let slices = [play_store::Slice {
            part: slice.part, offset: slice.offset, size: slice.size,
        }];
        let mut writers: Vec<&mut dyn std::io::Write> =
            vec![&mut out as &mut dyn std::io::Write];
        play_store::extract_slices(&mut entry, &slices, &mut writers)
            .map_err(|e| play_store::stage_err("解压", &format!("提取 product 分区失败（磁盘空间不足？）：{}", e)))?;
    }
    let size = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
    if size != slice.size {
        return Err(play_store::stage_err("解压", &format!(
            "product 分区大小不对（{}，应为 {}），未对手机做任何修改。", size, slice.size)));
    }
    let mut head = vec![0u8; 2048];
    use std::io::Read as _;
    let read = std::fs::File::open(&out_path)
        .and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    if !play_store::fs_magic_ok(image, &head[..read]) {
        return Err(play_store::stage_err("解压", &format!(
            "product 分区不是预期的 {} 文件系统（魔数不匹配），未对手机做任何修改。", image.fs_type)));
    }
    Ok(out_path)
}

/// Push + run the Gmail module guest script steps via Magisk su.
fn gmail_module_steps(
    sdk_path: &PathBuf, serial: &str, image: &play_store::PlayImage,
    steps: &[&str], report: &mut String,
) -> Result<String, String> {
    let cache = dirs::cache_dir().unwrap_or_else(std::env::temp_dir)
        .join("laiyu-playstore");
    let _ = std::fs::create_dir_all(&cache);
    let script_path = cache.join("gmail.sh");
    std::fs::write(&script_path, play_store::gmail_guest_script(image))
        .map_err(|e| play_store::stage_err("推送", &format!("写 Gmail 模块脚本失败：{}", e)))?;
    let _ = adb_bridge::shell(sdk_path, serial,
        &format!("mkdir -p {}", play_store::GMAIL_GUEST_DIR));
    adb_bridge::push(sdk_path, serial, &script_path.to_string_lossy(),
        &format!("{}/gmail.sh", play_store::GMAIL_GUEST_DIR))
        .map_err(|e| play_store::stage_err("推送", &format!("推送 Gmail 模块脚本失败：{}", e)))?;
    let mut log = String::new();
    for step in steps {
        let cmd = format!("sh {}/gmail.sh {}", play_store::GMAIL_GUEST_DIR, step);
        let (ok, out) = match adb_bridge::su_shell(sdk_path, serial, &cmd) {
            Ok(out) => (out.contains("OK:") || out.contains("gmail   "), out),
            Err(e) => (false, format!("[Magisk su 执行失败] {}", e)),
        };
        log.push_str(&format!("--- {} ---\n{}\n", step, out.trim()));
        report.push_str(&format!("\n[Gmail模块 {}] ok={}\n{}\n", step, ok, out.trim()));
        if !ok {
            return Err(play_store::stage_err("写入", &format!(
                "Gmail 模块步骤 {} 失败：\n{}", step,
                play_store::tail_lines(&log, 25))));
        }
    }
    Ok(log)
}

fn gmail_repair_diagnostics_blocking(
    app: &tauri::AppHandle,
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    id: &str,
) -> Result<String, String> {
    use tauri::Emitter;
    let progress = |stage: &str, detail: &str| {
        let _ = app.emit("play-store-progress",
            format!("【{}】{}", stage, detail));
    };
    let dev = store.get(id).ok_or("未找到这台手机")?;
    if dev.status != "running" || dev.port == 0 {
        return Err("请先启动手机，再点「Gmail/Google 应用修复」".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?
    );
    let serial = format!("emulator-{}", dev.port);
    if !adb_bridge::wait_ready(&sdk_path, &serial, 10) {
        return Err(format!(
            "无法通过 adb 连接这台手机（serial {}），请确认手机已启动完成。", serial));
    }
    if !wait_boot_identity_done(id, 180) {
        return Err(play_store::stage_err(play_store::STAGE_WAIT_BOOT,
            "手机身份自动恢复超过 3 分钟未完成，已停止以免冲突。稍后再次点击「Gmail/Google 应用修复」即可。"));
    }
    let sh = |cmd: &str| adb_bridge::shell(&sdk_path, &serial, cmd).unwrap_or_default();
    let mut report = String::new();
    report.push_str("=== Gmail/Google 应用修复前状态（beta.171：Gmail+Velvet 官方签名覆盖）===\n");
    for cmd in play_store::diagnostics_commands() {
        if cmd == "dumpsys window windows" { continue; }
        let out = sh(cmd);
        let shown = if cmd.starts_with("logcat") {
            play_store::filter_sign_in_logcat(&out, 60)
        } else {
            play_store::tail_lines(&out, 25)
        };
        report.push_str(&format!("\n--- {} ---\n{}\n", cmd, shown.trim()));
    }
    let device_dir = store.devices_dir.join(id);
    let _ = std::fs::create_dir_all(&device_dir);
    let log_path = device_dir.join("gmail-diagnostics.log");
    let sdk = sh("getprop ro.build.version.sdk");
    let abi = sh("getprop ro.product.cpu.abi");
    let image = play_store::image_for_sdk(&sdk);
    let gmail_path = sh(&format!("pm path {}", play_store::GMAIL_PACKAGE));
    let dumpsys_gm = sh(&format!("dumpsys package {}", play_store::GMAIL_PACKAGE));
    let location = play_store::gmail_location(&gmail_path, &dumpsys_gm);
    let mut version = play_store::parse_package_version(&dumpsys_gm);
    report.push_str(&format!(
        "\n[Gmail位置] {:?} pm_path={} sdk={} abi={}\n",
        location, gmail_path.trim(), sdk.trim(), abi.trim()));
    gmail_lock_guard(&sdk_path, &serial, &mut report);
    // beta.171 Velvet evidence BEFORE any change: cert, hash,
    // enabled state, logcat debug-cert/FATAL naming Velvet.
    // (Hypothesis, not proven: debug-signed Velvet crashes.)
    let velvet_path = sh(&format!("pm path {}", play_store::GOOGLE_APP_PACKAGE));
    let velvet_cert = sh(&format!(
        "dumpsys package {} | grep -E -m4 'versionName|enabled=|codePath|signatures'",
        play_store::GOOGLE_APP_PACKAGE));
    let velvet_sha = sh(
        "sha256sum /product/priv-app/Velvet/Velvet.apk 2>/dev/null | cut -d' ' -f1");
    let pre_logcat = sh("logcat -d -t 1500");
    let mut velvet_official = velvet_official_active(&sdk_path, &serial, image);
    report.push_str(&format!(
        "\n[Velvet修复前] pm_path={} sha256={} official_active={} debug_cert_rejected={} fatal={}\n{}\n",
        velvet_path.trim(), velvet_sha.trim(), velvet_official,
        play_store::logcat_debug_cert_rejected_for(&pre_logcat, play_store::GOOGLE_APP_PACKAGE),
        play_store::logcat_fatal_for(&pre_logcat, play_store::GOOGLE_APP_PACKAGE),
        velvet_cert.trim()));

    // Absent Gmail: recover from verified guest copy, unless
    // Velvet still needs the overlay (then fall through to the
    // combined overlay, which also restores system Gmail).
    if location == play_store::GmailLocation::Absent && velvet_official {
        if let Some(img) = image {
            let guest_hash = adb_bridge::su_shell(&sdk_path, &serial,
                &format!("sha256sum {} 2>/dev/null | cut -d' ' -f1",
                    play_store::GMAIL_GUEST_APK)).unwrap_or_default();
            if guest_hash.trim() == img.gmail_apk.1 {
                progress("写入", "检测到已校验的官方 Gmail 副本，安装为用户应用…");
                let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial,
                    &format!("pm install -r -d {}", play_store::GMAIL_GUEST_APK))
                    .unwrap_or((false, String::new()));
                report.push_str(&format!("\n[后备安装] ok={} {}\n", ok, out.trim()));
                if ok {
                    gmail_run_cmds(&sdk_path, &serial,
                        play_store::gmail_repair_commands(velvet_official), &mut report);
                    let launch = gmail_launch_and_check(&sdk_path, &serial, &mut report);
                    let logcat = sh("logcat -d -t 800");
                    let _ = std::fs::write(&log_path, &report);
                    return Ok(play_store::gmail_summary(
                        true, version.as_deref(), None, &launch, false,
                        &play_store::extract_crash_excerpt(&logcat, 6),
                        &play_store::classify_gmail_crash(&logcat),
                        &log_path.display().to_string(),
                        "系统版 Gmail 已隐藏，已把官方签名版装为用户应用；", velvet_official));
                }
            }
        }
        let _ = std::fs::write(&log_path, &report);
        return Ok(play_store::gmail_summary(
            false, None, None, &play_store::GmailLaunch::NotRunning,
            false, "", "", &log_path.display().to_string(), "", velvet_official));
    }

    // Is the official overlay already in place and hash-true?
    let module_hash = adb_bridge::su_shell(&sdk_path, &serial, &format!(
        "sha256sum {}/system/product/app/PrebuiltGmail/PrebuiltGmail.apk 2>/dev/null | cut -d' ' -f1",
        play_store::GMAIL_MODULE_DIR)).unwrap_or_default();
    let overlay_ok = image.map(|img| module_hash.trim() == img.gmail_apk.1)
        .unwrap_or(false);
    let velvet_module_hash = adb_bridge::su_shell(&sdk_path, &serial, &format!(
        "sha256sum {}/system/product/priv-app/Velvet/Velvet.apk 2>/dev/null | cut -d' ' -f1",
        play_store::GMAIL_MODULE_DIR)).unwrap_or_default();
    let velvet_overlay_ok = image
        .map(|img| velvet_module_hash.trim() == img.velvet_apk.1)
        .unwrap_or(false);
    report.push_str(&format!(
        "[Gmail模块] overlay_hash={} overlay_ok={} velvet_module_hash={} velvet_overlay_ok={}\n",
        module_hash.trim(), overlay_ok,
        velvet_module_hash.trim(), velvet_overlay_ok));
    let gmail_needs = matches!(location,
        play_store::GmailLocation::System
        | play_store::GmailLocation::DataUpdateOverSystem
        | play_store::GmailLocation::Absent) && !overlay_ok;
    let needs_system = gmail_needs || !velvet_overlay_ok;

    let mut system_note = String::new();
    let mut launch = play_store::GmailLaunch::NotRunning;
    let mut second_stage = false;
    let mut handled_system = false;

    if needs_system {
        let supported = image.filter(|_| abi.trim() == play_store::SUPPORTED_ABI);
        if supported.is_none() {
            system_note = format!(
                "这台手机是 API {}/{}，Gmail/Google 应用官方覆盖目前只支持 API 34/35 x86_64，未能替换系统版；",
                sdk.trim(), abi.trim());
            velvet_official = false;
            let _ = adb_bridge::shell_full(&sdk_path, &serial, "logcat -c");
            gmail_run_cmds(&sdk_path, &serial,
                play_store::gmail_repair_commands(false), &mut report);
            launch = gmail_launch_and_check(&sdk_path, &serial, &mut report);
            handled_system = true;
        }
        if let Some(img) = supported {
            if !fingerprint::has_magisk_retry(&sdk_path, &serial) {
                let _ = std::fs::write(&log_path, &report);
                return Err(play_store::stage_err("检查",
                    "这台手机还没有 Root（Magisk），无法覆盖 debug 签名的系统版 Gmail/Google 应用。请先点「Root」完成 Magisk Root，再点「Gmail/Google 应用修复」。诊断日志已写入 gmail-diagnostics.log。"));
            }
            handled_system = true;
            progress("检查",
                "系统版 Gmail/Google 应用改用官方签名版同路径覆盖（手机将自动重启，请勿关闭）…");
            // Download/cache + product slice (hash-pinned).
            let zip_path = ensure_official_image_zip(img, &progress)
                .map_err(|e| { let _ = std::fs::write(&log_path, &report); e })?;
            progress("解压", "提取 product 分区（官方 PrebuiltGmail+Velvet）…");
            let slice_path = extract_product_slice(img, &zip_path)
                .map_err(|e| { let _ = std::fs::write(&log_path, &report); e })?;
            let df_out = sh("df -k /data");
            if let Some(free) = play_store::parse_df_avail_bytes(&df_out) {
                let need = img.slices.iter().find(|s| s.part == "product")
                    .map(|s| s.size).unwrap_or(0) + img.gmail_apk.2 * 2
                    + img.velvet_apk.2 + 200 * 1024 * 1024;
                if free < need {
                    let _ = std::fs::write(&log_path, &report);
                    return Err(play_store::stage_err("检查", &format!(
                        "手机数据盘可用空间不足：可用 {:.2} GB，需要至少 {:.2} GB（临时 product 分区 + Gmail 模块）。请清理手机应用数据后再试。",
                        free as f64 / 1e9, need as f64 / 1e9)));
                }
            }
            progress("推送", "推送 product 分区到手机…");
            let _ = sh(&format!("mkdir -p {}", play_store::GMAIL_GUEST_DIR));
            adb_bridge::push(&sdk_path, &serial, &slice_path.to_string_lossy(),
                &format!("{}/product.img", play_store::GMAIL_GUEST_DIR))
                .map_err(|e| {
                    let _ = std::fs::write(&log_path, &report);
                    play_store::stage_err("推送", &format!(
                        "推送 product 分区失败（手机数据盘空间不足？）：{}",
                        play_store::tail_lines(&e, 5)))
                })?;
            progress("写入", "校验官方 Gmail+Velvet 哈希并组装 Magisk 覆盖模块…");
            gmail_module_steps(&sdk_path, &serial, img,
                &["prepare-overlay", "install-product", "finalize", "status"],
                &mut report)
                .map_err(|e| { let _ = std::fs::write(&log_path, &report); e })?;
            // A /data/app update layer (still debug) would shadow
            // the overlay: clear it before reboot (system app
            // uninstall = remove updates only, account data kept
            // by package manager for the system copy).
            if location == play_store::GmailLocation::DataUpdateOverSystem {
                progress("写入", "清除 /data/app 更新层（仍是 debug 版，会遮住官方覆盖）…");
                let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial,
                    &format!("pm uninstall {}", play_store::GMAIL_PACKAGE))
                    .unwrap_or((false, String::new()));
                report.push_str(&format!(
                    "\n[清更新层] pm uninstall ok={} {}\n", ok, out.trim()));
            }
            // Velvet /data/app update layer would shadow the
            // overlay the same way: clear it before reboot.
            if velvet_path.contains("/data/app/") {
                let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial,
                    &format!("pm uninstall {}", play_store::GOOGLE_APP_PACKAGE))
                    .unwrap_or((false, String::new()));
                report.push_str(&format!(
                    "\n[清更新层] Velvet pm uninstall ok={} {}\n", ok, out.trim()));
            }
            gmail_run_cmds(&sdk_path, &serial,
                play_store::velvet_fix_commands(false), &mut report);
            let _ = adb_bridge::shell_full(&sdk_path, &serial,
                &format!("pm clear --cache-only {}", play_store::GMAIL_PACKAGE));
            progress(play_store::STAGE_AUTO_RESTART,
                "官方 Gmail+Velvet 覆盖模块已装入，自动重启手机生效…");
            auto_restart_phone(&progress, store, id, &sdk_path, &serial)
                .map_err(|e| { let _ = std::fs::write(&log_path, &report); e })?;
            gmail_lock_guard(&sdk_path, &serial, &mut report);
            // Verify: module hash == pin, pm path/version, launch,
            // logcat free of debug-cert rejection.
            let hash_after = adb_bridge::su_shell(&sdk_path, &serial, &format!(
                "sha256sum {}/system/product/app/PrebuiltGmail/PrebuiltGmail.apk 2>/dev/null | cut -d' ' -f1",
                play_store::GMAIL_MODULE_DIR)).unwrap_or_default();
            let path_after = sh(&format!("pm path {}", play_store::GMAIL_PACKAGE));
            version = play_store::parse_package_version(
                &sh(&format!("dumpsys package {}", play_store::GMAIL_PACKAGE)));
            let velvet_hash_after = adb_bridge::su_shell(&sdk_path, &serial, &format!(
                "sha256sum {}/system/product/priv-app/Velvet/Velvet.apk 2>/dev/null | cut -d' ' -f1",
                play_store::GMAIL_MODULE_DIR)).unwrap_or_default();
            let velvet_path_after = sh(&format!("pm path {}", play_store::GOOGLE_APP_PACKAGE));
            report.push_str(&format!(
                "\n[覆盖校验] module_hash={} pin_match={} pm_path={} version={:?} velvet_module_hash={} velvet_pin_match={} velvet_pm_path={}\n",
                hash_after.trim(), hash_after.trim() == img.gmail_apk.1,
                path_after.trim(), version,
                velvet_hash_after.trim(), velvet_hash_after.trim() == img.velvet_apk.1,
                velvet_path_after.trim()));
            // Velvet first (its launch covers the screen), then
            // Gmail so Gmail ends in foreground. Velvet failure
            // re-disables Velvet only; it never triggers the
            // Gmail debloat fallback.
            velvet_official = velvet_hash_after.trim() == img.velvet_apk.1
                && velvet_verify_and_enable(&sdk_path, &serial, &mut report);
            let _ = adb_bridge::shell_full(&sdk_path, &serial, "logcat -c");
            gmail_run_cmds(&sdk_path, &serial,
                play_store::gmail_repair_commands(velvet_official), &mut report);
            launch = gmail_launch_and_check(&sdk_path, &serial, &mut report);
            let logcat_after = sh("logcat -d -t 800");
            let rejected = play_store::logcat_debug_cert_rejected(&logcat_after);
            report.push_str(&format!(
                "[覆盖校验] debug_cert_rejected={} launch={:?}\n", rejected, launch));
            if hash_after.trim() == img.gmail_apk.1
                && launch == play_store::GmailLaunch::Resumed && !rejected {
                system_note =
                    "已用官方签名版同路径覆盖 debug 签名的系统版 Gmail（Magisk 模块哈希与官方 pin 一致，重启后日志无 debug cert rejected）；"
                    .to_string();
            } else {
                // Automatic fallback: debloat + user-app install.
                second_stage = true;
                progress("写入",
                    "官方覆盖后 Gmail 仍未正常进入前台，自动后备：隐藏系统版并把官方 Gmail 装为用户应用（将再重启一次）…");
                report.push_str("\n=== 后备：debloat 系统版 + 用户应用安装 ===\n");
                gmail_module_steps(&sdk_path, &serial, img,
                    &["prepare-debloat", "finalize", "status"], &mut report)
                    .map_err(|e| { let _ = std::fs::write(&log_path, &report); e })?;
                let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial,
                    &format!("pm uninstall --user 0 {}", play_store::GMAIL_PACKAGE))
                    .unwrap_or((false, String::new()));
                report.push_str(&format!(
                    "[后备] pm uninstall --user 0 ok={} {}\n", ok, out.trim()));
                gmail_run_cmds(&sdk_path, &serial,
                    play_store::velvet_fix_commands(false), &mut report);
                progress(play_store::STAGE_AUTO_RESTART,
                    "系统版 Gmail 已隐藏，自动重启后安装官方用户版…");
                auto_restart_phone(&progress, store, id, &sdk_path, &serial)
                    .map_err(|e| { let _ = std::fs::write(&log_path, &report); e })?;
                gmail_lock_guard(&sdk_path, &serial, &mut report);
                let guest_hash = adb_bridge::su_shell(&sdk_path, &serial,
                    &format!("sha256sum {} 2>/dev/null | cut -d' ' -f1",
                        play_store::GMAIL_GUEST_APK)).unwrap_or_default();
                report.push_str(&format!(
                    "[后备] guest_apk_hash={} pin_match={}\n",
                    guest_hash.trim(), guest_hash.trim() == img.gmail_apk.1));
                if guest_hash.trim() != img.gmail_apk.1 {
                    let _ = std::fs::write(&log_path, &report);
                    return Err(play_store::stage_err("校验",
                        "后备安装用的官方 Gmail 副本哈希与 pin 不一致，已停止安装。诊断日志：gmail-diagnostics.log，请把日志发给开发者。"));
                }
                progress("写入", "安装官方 Gmail 为用户应用…");
                let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial,
                    &format!("pm install -r -d {}", play_store::GMAIL_GUEST_APK))
                    .unwrap_or((false, String::new()));
                report.push_str(&format!(
                    "[后备安装] pm install ok={} {}\n", ok, out.trim()));
                let path_fb = sh(&format!("pm path {}", play_store::GMAIL_PACKAGE));
                version = play_store::parse_package_version(
                    &sh(&format!("dumpsys package {}", play_store::GMAIL_PACKAGE)));
                report.push_str(&format!(
                    "[后备校验] pm_path={} version={:?}\n", path_fb.trim(), version));
                // Debloat module kept the Velvet overlay when
                // its hash matched; re-verify before Gmail.
                velvet_official = velvet_official_active(&sdk_path, &serial, Some(img))
                    && velvet_verify_and_enable(&sdk_path, &serial, &mut report);
                let _ = adb_bridge::shell_full(&sdk_path, &serial, "logcat -c");
                gmail_run_cmds(&sdk_path, &serial,
                    play_store::gmail_repair_commands(velvet_official), &mut report);
                launch = gmail_launch_and_check(&sdk_path, &serial, &mut report);
                system_note = if ok {
                    "官方覆盖未生效，已自动后备：Magisk 隐藏 debug 系统版并把官方签名 Gmail 装为用户应用；"
                        .to_string()
                } else {
                    format!("官方覆盖未生效，后备用户版安装失败（{}）；",
                        play_store::tail_lines(&out, 2).replace('\n', " | "))
                };
            }
        }
    }

    if !handled_system {
        // Already official overlay / user app: beta.169 stage1+2.
        if overlay_ok {
            system_note =
                "系统版 Gmail 已是官方签名覆盖版（Magisk 模块哈希与官方 pin 一致）；"
                .to_string();
        }
        // Velvet already official: verify it opens (failure
        // re-disables it), then Gmail ends in foreground.
        if velvet_official {
            velvet_official = velvet_verify_and_enable(
                &sdk_path, &serial, &mut report);
        }
        let _ = adb_bridge::shell_full(&sdk_path, &serial, "logcat -c");
        report.push_str("\n=== 第一阶段修复 ===\n");
        gmail_run_cmds(&sdk_path, &serial,
            play_store::gmail_repair_commands(velvet_official), &mut report);
        launch = gmail_launch_and_check(&sdk_path, &serial, &mut report);
        if launch != play_store::GmailLaunch::Resumed {
            second_stage = true;
            report.push_str("\n=== 第二阶段修复（Gmail-only 重试，未清 Play/GMS 缓存）===\n");
            gmail_run_cmds(&sdk_path, &serial,
                play_store::gmail_second_stage_commands(velvet_official), &mut report);
            launch = gmail_launch_and_check(&sdk_path, &serial, &mut report);
        }
        version = play_store::parse_package_version(
            &sh(&format!("dumpsys package {}", play_store::GMAIL_PACKAGE)))
            .or(version);
    }

    let webview_dump = sh("dumpsys webviewupdate");
    let webview = play_store::parse_current_webview(&webview_dump);
    report.push_str(&format!("\n--- 修复后 dumpsys webviewupdate ---\n{}\n",
        play_store::tail_lines(&webview_dump, 25)));
    let logcat = sh("logcat -d -t 800");
    let crash = play_store::extract_crash_excerpt(&logcat, 6);
    let conclusion = play_store::classify_gmail_crash(&logcat);
    report.push_str(&format!("\n--- 崩溃结论 ---\n{}\n", conclusion));
    report.push_str(&format!("\n--- 崩溃线索 ---\n{}\n", crash));
    report.push_str(&format!("\n--- 过滤日志 ---\n{}\n",
        play_store::filter_sign_in_logcat(&logcat, 60)));
    let written = std::fs::write(&log_path, &report).is_ok();
    Ok(play_store::gmail_summary(
        true,
        version.as_deref(),
        webview.as_deref(),
        &launch,
        second_stage,
        &crash,
        &conclusion,
        &if written {
            log_path.display().to_string()
        } else {
            format!("{}（写入失败）", log_path.display())
        },
        &system_note,
        velvet_official,
    ))
}


/// beta.160/164: blind PIN entry for the FLAG_SECURE credential
/// prompt. The mirror is black by Android rule, but input still
/// reaches the window. Safety gates, in order: phone running,
/// and `locksettings verify` proves the fallback PIN is the
/// current credential — a user's own different PIN is never
/// guessed. Focus is recorded for the success note only and
/// never blocks (beta.164: 点击即确认，校验后直接输入).
#[tauri::command]
async fn play_enter_fallback_pin(
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let config = config.inner().clone();
    let store = store.inner().clone();
    match tauri::async_runtime::spawn_blocking(move || {
        play_enter_fallback_pin_blocking(&config, &store, &id)
    })
    .await
    {
        Ok(result) => result,
        Err(e) => Err(format!("自动输入 PIN 内部错误（已拦截）：{}", e)),
    }
}

fn play_enter_fallback_pin_blocking(
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    id: &str,
) -> Result<String, String> {
    let dev = store.get(id).ok_or("未找到这台手机")?;
    if dev.status != "running" || dev.port == 0 {
        return Err("请先启动手机，打开 Play 点 Use password 到黑屏页，再点「黑屏自动输入 PIN」".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?
    );
    let serial = format!("emulator-{}", dev.port);
    if !adb_bridge::wait_ready(&sdk_path, &serial, 10) {
        return Err(format!(
            "无法通过 adb 连接这台手机（serial {}），请确认手机已启动完成。",
            serial
        ));
    }
    // beta.164: capture focus/topResumedActivity/FLAG_SECURE
    // only for the success note. It never blocks: the explicit
    // click is the consent and the PIN is still only typed
    // after locksettings verify proves 1234 is current.
    let focus_out = adb_bridge::shell(
        &sdk_path,
        &serial,
        "dumpsys window windows | grep -E 'mCurrentFocus|mFocusedApp'",
    )
    .unwrap_or_default();
    let mut focus = play_store::parse_focus_activity(&focus_out).unwrap_or_default();
    let mut focused_secure: Option<bool> = None;
    if !play_store::is_credential_focus(&focus) {
        let act_out = adb_bridge::shell(
            &sdk_path,
            &serial,
            "dumpsys activity activities | grep -E 'topResumedActivity|ResumedActivity'",
        )
        .unwrap_or_default();
        if let Some(top) = play_store::parse_focus_activity(&act_out) {
            if play_store::is_credential_focus(&top) || focus.is_empty() {
                focus = top;
            }
        }
    }
    let win_out = adb_bridge::shell(&sdk_path, &serial, "dumpsys window windows")
        .unwrap_or_default();
    if !focus.is_empty() && !play_store::is_credential_focus(&focus) {
        focused_secure = play_store::parse_focused_window_secure(&win_out);
    }
    // beta.165: if the credential prompt never launched
    // (transparent stuck SheetUiBuilderHostActivity, no
    // credential window — 2026-12-26 diagnostic log), typing
    // the PIN is typing into nothing. Recover instead: close
    // the stuck sheet, clear Play cache, tell the user to tap
    // Use password again (then this button inputs for real).
    if play_store::prompt_not_launched(&focus, &win_out) {
        eprintln!("[Play自动PIN] 密码窗未拉起（卡住的透明 Sheet），执行恢复而非盲打");
        for cmd in play_store::stuck_sheet_recovery_commands() {
            let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial, &cmd)
                .unwrap_or((false, String::new()));
            eprintln!("[Play自动PIN] {} -> ok={} {}", cmd, ok, play_store::tail_lines(&out, 1));
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        return Ok(
            "检测到密码确认窗未拉起：Play 的透明页面卡住了（不是安全窗口黑屏，盲打 PIN 无效）。已关闭卡住页面并清除 Play 缓存。请重新打开 Play 商店，选 Use biometrics 后点「指纹验证」；Use password 要的是谷歌账号密码。若反复卡住，请点「Play 登录黑屏修复/诊断」（会重注册锁屏 PIN），或点「用模拟器窗口打开」手动输入。".into(),
        );
    }
    // beta.164: focus never blocks the explicit click (blocked
    // three releases running: 焦点未知 beta.162, Play billing
    // acquire activity beta.163). 点击即确认，校验后直接输入；
    // focus is only noted in the success message below.
    let _ = play_store::pin_entry_allowed(&focus, focused_secure);
    let focus_note = if focus.is_empty() {
        "（焦点未知，安全窗口常见；已按你的点击在校验 PIN 后输入）".to_string()
    } else if play_store::is_credential_focus(&focus) {
        "（已确认密码确认页）".to_string()
    } else if focused_secure == Some(true) {
        "（焦点窗口带 FLAG_SECURE；已按你的点击在校验 PIN 后输入）".to_string()
    } else {
        format!(
            "（焦点：{}；已按你的点击在校验 PIN 后直接输入，不再按焦点拦截）",
            focus
        )
    };
    let (ok, out) = adb_bridge::shell_full(
        &sdk_path,
        &serial,
        &play_store::pin_verify_command(),
    )
    .unwrap_or((false, String::new()));
    if !play_store::classify_pin_verify(ok, &out) {
        return Err(format!(
            "校验未通过：PIN {} 不是这台手机当前的锁屏密码，未输入（避免猜错触发锁定）。请点「用模拟器窗口打开」，在模拟器窗口里输入你自己的锁屏密码/PIN。校验输出：{}",
            play_store::FALLBACK_LOCK_PIN,
            play_store::tail_lines(&out, 3)
        ));
    }
    // beta.165: wake the display and dismiss the keyguard
    // first (a sleeping display / bouncer swallows injected
    // input), then type the PIN as digit keyevents 8/9/10/11
    // + enter 66 with delays — `input text` goes through the
    // IME path, which the FLAG_SECURE PIN pad can ignore.
    // Best-effort wake: a wake failure must not block entry.
    for cmd in play_store::pin_wake_commands() {
        let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial, &cmd)
            .unwrap_or((false, String::new()));
        eprintln!("[Play自动PIN] {} -> ok={} {}", cmd, ok, play_store::tail_lines(&out, 1));
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let mut entry_ok = true;
    let mut entry_err = String::new();
    for cmd in play_store::pin_entry_commands() {
        let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial, &cmd)
            .unwrap_or((false, String::new()));
        eprintln!("[Play自动PIN] {} -> ok={} {}", cmd, ok, play_store::tail_lines(&out, 1));
        if !ok {
            entry_ok = false;
            entry_err = format!("{}：{}", cmd, play_store::tail_lines(&out, 3));
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(350));
    }
    if !entry_ok {
        // Fallback: old text injection, then enter.
        eprintln!("[Play自动PIN] digit keyevents failed ({}), falling back to input text", entry_err);
        for cmd in play_store::pin_entry_fallback_commands() {
            let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial, &cmd)
                .unwrap_or((false, String::new()));
            eprintln!("[Play自动PIN] fallback {} -> ok={} {}", cmd, ok, play_store::tail_lines(&out, 1));
            if !ok {
                return Err(format!(
                    "输入 PIN 时命令失败（{}；备用输入也失败 {}：{}）。可改点「用模拟器窗口打开」手动输入。",
                    entry_err,
                    cmd,
                    play_store::tail_lines(&out, 3)
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }
    Ok(format!(
        "已校验并自动输入 PIN {} + 回车{}。等几秒看投屏是否离开黑屏进入 Play；若仍黑屏，再点一次本按钮，或点「用模拟器窗口打开」在模拟器窗口里确认页面状态。",
        play_store::FALLBACK_LOCK_PIN, focus_note
    ))
}

/// beta.165: one-click 解除锁屏密码让Play跳过验证. The
/// password/biometric activity itself renders black even in
/// the emulator window (user 2026-12-26), so remove the
/// lockscreen credential: Play purchase verification then
/// has no password to ask for. Fallback PIN cleared only
/// after verify; root clear variants for a user's own PIN;
/// never guesses. On success disables lockscreen, clears
/// Play cache and relaunches Play main activity.
#[tauri::command]
async fn play_clear_lock_credential(
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let config = config.inner().clone();
    let store = store.inner().clone();
    match tauri::async_runtime::spawn_blocking(move || {
        play_clear_lock_credential_blocking(&config, &store, &id)
    })
    .await
    {
        Ok(result) => result,
        Err(e) => Err(format!("关闭锁屏PIN内部错误（已拦截）：{}", e)),
    }
}

fn play_clear_lock_credential_blocking(
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    id: &str,
) -> Result<String, String> {
    let dev = store.get(id).ok_or("未找到这台手机")?;
    if dev.status != "running" || dev.port == 0 {
        return Err("请先启动手机，再点「关闭锁屏PIN」".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?
    );
    let serial = format!("emulator-{}", dev.port);
    if !adb_bridge::wait_ready(&sdk_path, &serial, 10) {
        return Err(format!(
            "无法通过 adb 连接这台手机（serial {}），请确认手机已启动完成。",
            serial
        ));
    }
    let verify_fallback = |sdk_path: &PathBuf, serial: &str| -> bool {
        let (ok, out) = adb_bridge::shell_full(
            sdk_path,
            serial,
            &play_store::pin_verify_command(),
        )
        .unwrap_or((false, String::new()));
        play_store::classify_pin_verify(ok, &out)
    };
    let cleared_now = |sdk_path: &PathBuf, serial: &str| -> bool {
        let dump = adb_bridge::shell(sdk_path, serial, "dumpsys lock_settings")
            .unwrap_or_default();
        play_store::credential_cleared(&dump, verify_fallback(sdk_path, serial))
    };
    if cleared_now(&sdk_path, &serial) {
        // Already no credential: still disable lockscreen +
        // relaunch Play so verification skips cleanly.
        for cmd in play_store::after_clear_credential_commands() {
            let _ = adb_bridge::shell_full(&sdk_path, &serial, &cmd);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        return Ok("关闭锁屏PIN完成：这台手机本来就没有锁屏密码，已关闭锁屏并重新打开 Play。请看 Play 验证页是否已消失；若仍弹验证，改走「指纹验证」。".into());
    }
    let verified = verify_fallback(&sdk_path, &serial);
    let mut raws: Vec<String> = Vec::new();
    for cmd in play_store::clear_credential_commands(verified) {
        let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial, &cmd)
            .unwrap_or((false, String::new()));
        eprintln!("[Play解除锁屏] {} -> ok={} {}", cmd, ok, play_store::tail_lines(&out, 1));
        if !out.trim().is_empty() {
            raws.push(format!("{} => {}", cmd, play_store::tail_lines(&out, 2).replace('\n', " | ")));
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
        if cleared_now(&sdk_path, &serial) {
            for cmd in play_store::after_clear_credential_commands() {
                let (ok, out) = adb_bridge::shell_full(&sdk_path, &serial, &cmd)
                    .unwrap_or((false, String::new()));
                eprintln!("[Play解除锁屏] {} -> ok={} {}", cmd, ok, play_store::tail_lines(&out, 1));
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            return Ok("关闭锁屏PIN成功（已校验凭据已清除），已关闭锁屏、清除 Play 缓存并重新打开 Play。请看 Play 验证页是否已消失、能直接进入；若仍弹验证，改走「指纹验证」。这台手机现在没有锁屏密码，开机也不会再自动设置 PIN。".into());
        }
    }
    eprintln!("[关闭锁屏PIN] 未能清除，原始输出：{}", raws.join("；"));
    Err("关闭锁屏PIN未成功：当前锁屏密码可能不是 1234，或 Root 未生效。请确认锁屏 PIN 是 1234 后重试；是你自己设的密码时，先在手机「设置→安全→屏幕锁定」手动改为无。".into())
}

/// beta.165: one-click 指纹验证. Play "Use password" asks for
/// the Google Account password (not lockscreen PIN) and that
/// activity renders black even in the emulator window, so
/// authenticate with the emulator fingerprint instead:
/// `adb emu finger touch 1` during the biometric prompt.
/// Not enrolled yet: open fingerprint enrollment settings and
/// guide the user (confirm lock PIN 1234, then tap this
/// button repeatedly on the enrollment page to inject
/// touches). Sensor absent: hw.fingerprint is enabled in AVD
/// config at preflight, so stop+start the phone once.
#[tauri::command]
async fn play_fingerprint_auth(
    config: tauri::State<'_, Arc<Mutex<Config>>>,
    store: tauri::State<'_, Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let config = config.inner().clone();
    let store = store.inner().clone();
    match tauri::async_runtime::spawn_blocking(move || {
        play_fingerprint_auth_blocking(&config, &store, &id)
    })
    .await
    {
        Ok(result) => result,
        Err(e) => Err(format!("指纹验证内部错误（已拦截）：{}", e)),
    }
}

fn emu_finger(sdk_path: &PathBuf, serial: &str, action: &str) -> (bool, String) {
    let adb = sdk::get_adb_path(sdk_path);
    match sdk::new_command(&adb)
        .args(["-s", serial, "emu", "finger", action, "1"])
        .output()
    {
        Ok(out) => (
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        ),
        Err(e) => (false, e.to_string()),
    }
}

fn play_fingerprint_auth_blocking(
    config: &Arc<Mutex<Config>>,
    store: &Arc<DeviceStore>,
    id: &str,
) -> Result<String, String> {
    let dev = store.get(id).ok_or("未找到这台手机")?;
    if dev.status != "running" || dev.port == 0 {
        return Err("请先启动手机，再点「指纹验证」".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?
    );
    let serial = format!("emulator-{}", dev.port);
    if !adb_bridge::wait_ready(&sdk_path, &serial, 10) {
        return Err(format!(
            "无法通过 adb 连接这台手机（serial {}），请确认手机已启动完成。",
            serial
        ));
    }
    let fp_dump = adb_bridge::shell(&sdk_path, &serial, "dumpsys fingerprint")
        .unwrap_or_default();
    let sensor = play_store::fingerprint_sensor_present(&fp_dump);
    let enrolled = play_store::fingerprint_enrolled(&fp_dump);
    eprintln!(
        "[Play指纹] sensor={} enrolled={} dump_tail={}",
        sensor,
        enrolled,
        play_store::tail_lines(&fp_dump, 3).replace('\n', " | ")
    );
    if !sensor {
        return Ok("这台手机当前没有指纹传感器（dumpsys fingerprint 无服务）。已在 AVD 配置启用 hw.fingerprint=yes，请停止再启动这台手机后，再点「指纹验证」录入指纹。".into());
    }
    if !enrolled {
        // beta.166: enrollment wizard is FLAG_SECURE (black
        // in mirroring); drive it automatically via
        // uiautomator instead of asking the user to walk a
        // page they cannot see.
        return auto_enroll_fingerprint(&sdk_path, &serial);
    }
    // Enrolled: inject touches until the prompt leaves or
    // attempts run out (enrollment-style repeats are harmless
    // on an auth prompt; first accepted touch completes it).
    for attempt in 1..=5 {
        let (ok, out) = emu_finger(&sdk_path, &serial, "touch");
        eprintln!("[Play指纹] emu finger touch 1 attempt={} ok={} {}", attempt, ok, play_store::tail_lines(&out, 1));
        if !ok {
            return Err(format!(
                "指纹触摸注入失败：{}。请停止再启动手机（指纹传感器配置本次启动生效）后重试。",
                play_store::tail_lines(&out, 3)
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let _ = emu_finger(&sdk_path, &serial, "remove");
        let focus_out = adb_bridge::shell(
            &sdk_path,
            &serial,
            "dumpsys window windows | grep -E 'mCurrentFocus|mFocusedApp'",
        )
        .unwrap_or_default();
        let focus = play_store::parse_focus_activity(&focus_out).unwrap_or_default();
        if !play_store::is_credential_focus(&focus)
            && !play_store::is_stuck_sheet_focus(&focus)
        {
            return Ok("已注入指纹触摸（emu finger touch 1），验证页面已离开。若 Play 已进入，验证完成；若仍停在验证页，选「Use biometrics」后再点一次「指纹验证」。".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Ok("已注入 5 次指纹触摸（emu finger touch 1）。若 Play 仍停在验证页：确认选的是「Use biometrics」而不是 Use password（那要谷歌账号密码），再点一次「指纹验证」；仍不行点「Play 登录黑屏修复/诊断」发日志。".into())
}

/// beta.166: drive the fingerprint enrollment wizard blind.
/// The wizard is FLAG_SECURE (black in mirroring, status bar
/// only — user screenshot 2026-12-26; software rendering was
/// black too), so the user cannot walk it by eye.
/// uiautomator dump is not blocked by FLAG_SECURE: dump,
/// decide (play_store::decide_enroll_action), tap / enter the
/// verified fallback PIN / inject emu finger touches, until
/// dumpsys fingerprint reports an enrolled finger. The PIN
/// is only ever entered after locksettings verify proves
/// 1234 is the current credential — never guessed.
fn auto_enroll_fingerprint(sdk_path: &PathBuf, serial: &str) -> Result<String, String> {
    let (ok, out) = adb_bridge::shell_full(sdk_path, serial, &play_store::pin_verify_command())
        .unwrap_or((false, String::new()));
    if !play_store::classify_pin_verify(ok, &out) {
        // beta.169: if user cleared lock PIN (marker=1), do
        // NOT restore PIN 1234 for fingerprint enrollment —
        // that brought back Play "Verify your purchases".
        // Cleared lock is the verification-skip route; tell
        // user to re-run 关闭锁屏PIN instead.
        let marker = adb_bridge::shell(
            sdk_path, serial,
            &format!("settings get global {}", play_store::LOCK_PIN_CLEARED_MARKER),
        ).unwrap_or_default();
        if marker.trim() == "1" {
            for cmd in play_store::lock_cleared_guard_commands() {
                let _ = adb_bridge::shell_full(sdk_path, serial, &cmd);
            }
            return Ok("你已关闭锁屏PIN，Play 验证本应直接跳过，指纹录入需要锁屏凭据、会把 PIN 恢复并让验证页回来，所以没有自动恢复 PIN。若 Play 仍弹 Verify your purchases，请点「关闭锁屏PIN」再打开 Play；Use password 要的是谷歌账号密码（不是锁屏 PIN）。".into());
        }
        let _ = ensure_fallback_pin(sdk_path, serial);
        let (ok2, out2) =
            adb_bridge::shell_full(sdk_path, serial, &play_store::pin_verify_command())
                .unwrap_or((false, String::new()));
        if !play_store::classify_pin_verify(ok2, &out2) {
            return Ok("尚未录入指纹，且锁屏 PIN 不是 1234（自动录入只在校验通过后才输入 PIN，不会猜你的密码）。请点「用模拟器窗口打开」重启，在模拟器窗口里手动录入指纹（设置→安全→指纹，确认你自己的锁屏密码）；或先把锁屏 PIN 改为 1234，再点「指纹验证」自动录入。".into());
        }
    }
    for intent in play_store::fingerprint_enroll_intents() {
        let (ok, out) = adb_bridge::shell_full(sdk_path, serial, &intent)
            .unwrap_or((false, String::new()));
        eprintln!("[Play指纹自动录入] {} -> ok={} {}", intent, ok, play_store::tail_lines(&out, 1));
        if ok && !out.to_lowercase().contains("error") {
            break;
        }
    }
    let mut pin_attempts: u32 = 0;
    let mut more_tapped = false;
    let mut last_summary = String::new();
    let mut same_screen: u32 = 0;
    for step in 1..=45u32 {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let _ = adb_bridge::shell_full(
            sdk_path,
            serial,
            "uiautomator dump /sdcard/laiyu-ui.xml",
        );
        let xml = adb_bridge::shell(sdk_path, serial, "cat /sdcard/laiyu-ui.xml")
            .unwrap_or_default();
        let nodes = play_store::parse_uiautomator_nodes(&xml);
        let summary = play_store::screen_text_summary(&nodes);
        if summary == last_summary && !summary.is_empty() {
            same_screen += 1;
        } else {
            same_screen = 0;
            last_summary = summary.clone();
        }
        let action = play_store::decide_enroll_action(&nodes, pin_attempts, more_tapped);
        eprintln!(
            "[Play指纹自动录入] step={} action={:?} screen={}",
            step,
            action,
            play_store::tail_lines(&summary, 1)
        );
        match action {
            play_store::EnrollAction::Tap(x, y, label) => {
                if label == "更多" {
                    more_tapped = true;
                }
                let _ = adb_bridge::shell_full(
                    sdk_path,
                    serial,
                    &format!("input tap {} {}", x, y),
                );
            }
            play_store::EnrollAction::EnterPin => {
                pin_attempts += 1;
                // Tap keypad digits when exposed, else keyevents
                // (8/9/10/11 = 1/2/3/4, 66 = ENTER).
                let mut tapped_all = true;
                for digit in ["1", "2", "3", "4"] {
                    match play_store::keypad_tap(&nodes, digit) {
                        Some((x, y)) => {
                            let _ = adb_bridge::shell_full(
                                sdk_path,
                                serial,
                                &format!("input tap {} {}", x, y),
                            );
                            std::thread::sleep(std::time::Duration::from_millis(350));
                        }
                        None => {
                            tapped_all = false;
                            break;
                        }
                    }
                }
                if !tapped_all {
                    for code in [8, 9, 10, 11] {
                        let _ = adb_bridge::shell_full(
                            sdk_path,
                            serial,
                            &format!("input keyevent {}", code),
                        );
                        std::thread::sleep(std::time::Duration::from_millis(350));
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(600));
                match play_store::keypad_tap(&nodes, "enter")
                    .or_else(|| play_store::keypad_tap(&nodes, "确认"))
                {
                    Some((x, y)) => {
                        let _ = adb_bridge::shell_full(
                            sdk_path,
                            serial,
                            &format!("input tap {} {}", x, y),
                        );
                    }
                    None => {
                        let _ = adb_bridge::shell_full(sdk_path, serial, "input keyevent 66");
                    }
                }
            }
            play_store::EnrollAction::FingerTouch => {
                for _ in 0..4 {
                    let _ = emu_finger(sdk_path, serial, "touch");
                    std::thread::sleep(std::time::Duration::from_millis(900));
                    let _ = emu_finger(sdk_path, serial, "remove");
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                let dump = adb_bridge::shell(sdk_path, serial, "dumpsys fingerprint")
                    .unwrap_or_default();
                if play_store::fingerprint_enrolled(&dump) {
                    let _ = adb_bridge::shell_full(sdk_path, serial, "input keyevent 4");
                    return Ok("指纹已自动录入完成（录入页是安全窗口、投屏黑屏属正常，全程自动走完，无需看见页面）。现在打开 Play 商店 → Verify your purchases → 选「Use biometrics」，出现指纹提示时点「指纹验证」完成验证。".into());
                }
            }
            play_store::EnrollAction::Done => {
                let dump = adb_bridge::shell(sdk_path, serial, "dumpsys fingerprint")
                    .unwrap_or_default();
                if play_store::fingerprint_enrolled(&dump) {
                    let _ = adb_bridge::shell_full(sdk_path, serial, "input keyevent 4");
                    return Ok("指纹已自动录入完成（录入页是安全窗口、投屏黑屏属正常，全程自动走完，无需看见页面）。现在打开 Play 商店 → Verify your purchases → 选「Use biometrics」，出现指纹提示时点「指纹验证」完成验证。".into());
                }
            }
            play_store::EnrollAction::Wait => {
                // Stuck on one unrecognised screen: stop and
                // report its labels instead of tapping blind.
                if same_screen >= 8 {
                    break;
                }
            }
        }
    }
    let dump = adb_bridge::shell(sdk_path, serial, "dumpsys fingerprint")
        .unwrap_or_default();
    if play_store::fingerprint_enrolled(&dump) {
        return Ok("指纹已录入完成。现在打开 Play 商店 → Verify your purchases → 选「Use biometrics」，出现指纹提示时点「指纹验证」完成验证。".into());
    }
    Ok(format!(
        "自动录入未走完（停在页面：{}）。录入页投屏黑屏是安全窗口规则、不是卡死。请先停止再启动这台手机（beta.166 禁用 Vulkan 的启动参数生效），再点一次「指纹验证」；仍不行请把这条提示截图发来（页面文字能定位卡在哪一步），或点「用模拟器窗口打开」在模拟器窗口里手动录入。",
        if last_summary.is_empty() { "无页面文字".to_string() } else { last_summary }
    ))
}

/// Windows system proxy (WinINET) as a curl --proxy URL, when set.
/// curl does not read it by itself.
fn windows_system_proxy() -> Option<String> {
    #[cfg(windows)]
    {
        let out = sdk::new_command(std::path::Path::new("reg"))
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
                "/v", "ProxyEnable",
            ])
            .output()
            .ok()?;
        let enable = String::from_utf8_lossy(&out.stdout).to_string();
        let out = sdk::new_command(std::path::Path::new("reg"))
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
                "/v", "ProxyServer",
            ])
            .output()
            .ok()?;
        let server = String::from_utf8_lossy(&out.stdout).to_string();
        play_store::parse_reg_proxy(&format!("{}\n{}", enable, server))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

// ── Screenshot ──

#[tauri::command]
fn take_screenshot(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("Device must be running to take a screenshot".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    let serial = format!("emulator-{}", dev.port);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let out = std::env::temp_dir().join(format!("laiyu_{}_{}.png", id, stamp));
    adb_bridge::screenshot(&sdk_path, &serial, &out.to_string_lossy())?;
    Ok(out.to_string_lossy().to_string())
}

// ── Install Magisk App APK ──

/// Install the bundled Magisk App (same 30.6 as the patched core —
/// no in-app update needed). Normally done by Magisk Root itself;
/// this button is the manual补装 path.
#[tauri::command]
fn install_magisk_apk(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    if dev.status != "running" || dev.port == 0 {
        return Err("请先启动手机，再安装 Magisk 应用".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?
    );
    let apk = magisk_root::bundled_magisk_apk().ok_or_else(|| {
        format!("内置 Magisk 资产 {} 未找到（打包资源缺失）", magisk_root::MAGISK_ASSET_NAME)
    })?;
    magisk_root::verify_magisk_asset(&apk)?;
    let serial = format!("emulator-{}", dev.port);
    let log_path = store.devices_dir.join(&dev.id).join(magisk_root::ROOT_LOG_NAME);
    // beta.138: clear a corrupted existing package first.
    let _ = magisk_root::adb(
        &sdk_path, &serial,
        &["shell", "pm", "uninstall", "com.topjohnwu.magisk"],
        std::time::Duration::from_secs(60), &log_path,
    );
    let out = magisk_root::adb(
        &sdk_path,
        &serial,
        &["install", "-r", &apk.to_string_lossy()],
        std::time::Duration::from_secs(180),
        &log_path,
    )?;
    if out.success && out.stdout.contains("Success") {
        Ok(format!(
            "Magisk 应用 {} 已安装 ✓（与 Root 核心同版本，不需要在 App 里更新）",
            magisk_root::MAGISK_VERSION
        ))
    } else {
        Err(format!(
            "安装 Magisk 应用失败：{}{}",
            out.stdout.trim(),
            out.stderr.trim()
        ))
    }
}

// ── Device Templates ──
#[tauri::command]
fn list_device_templates(config: tauri::State<Arc<Mutex<Config>>>) -> Result<Vec<String>, String> {
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?
    );
    sdk::check_sdk_tools(&sdk_path)?;
    avd_manager::list_device_definitions(&sdk_path)
}

// ── Config ──
#[tauri::command]
fn get_config(config: tauri::State<Arc<Mutex<Config>>>) -> Config {
    config.lock().unwrap().clone()
}

#[tauri::command]
fn set_sdk_path(config: tauri::State<Arc<Mutex<Config>>>, config_path_state: tauri::State<PathBuf>, path: String) -> Result<(), String> {
    let mut cfg = config.lock().unwrap();
    cfg.sdk_path = Some(path);
    config::save(&config_path_state, &cfg);
    Ok(())
}


/// Effective devices directory for a config value ("devices" = platform default).
fn effective_devices_dir(cfg: &Config) -> PathBuf {
    if cfg.devices_dir != Config::default().devices_dir {
        PathBuf::from(&cfg.devices_dir)
    } else {
        paths::devices_dir()
    }
}

#[tauri::command]
fn update_config(
    config: tauri::State<Arc<Mutex<Config>>>,
    config_path: tauri::State<PathBuf>,
    sdk_path: Option<String>,
    devices_dir: Option<String>,
    api_server_port: Option<u16>,
    default_headless: Option<bool>,
    auto_start_api: Option<bool>,
    default_api_level: Option<u8>,
    default_abi: Option<String>,
    default_tag: Option<String>,
) -> Result<(), String> {
    let mut cfg = config.lock().unwrap();
    if let Some(v) = sdk_path { cfg.sdk_path = Some(v); }
    if let Some(v) = devices_dir {
        // Record where the data currently lives so next startup can move it
        // to the new location and rewrite AVD pointers (auto-migration).
        let old_effective = effective_devices_dir(&cfg);
        let new_effective = if v != Config::default().devices_dir {
            PathBuf::from(&v)
        } else {
            paths::devices_dir()
        };
        if old_effective != new_effective {
            cfg.pending_devices_migration_from = Some(old_effective.to_string_lossy().to_string());
        }
        cfg.devices_dir = v;
    }
    if let Some(v) = api_server_port { cfg.api_server_port = v; }
    if let Some(v) = default_headless { cfg.default_headless = v; }
    if let Some(v) = auto_start_api { cfg.auto_start_api = v; }
    if let Some(v) = default_api_level { cfg.default_api_level = v; }
    if let Some(v) = default_abi { cfg.default_abi = v; }
    if let Some(v) = default_tag { cfg.default_tag = v; }
    config::save(&config_path, &cfg);
    Ok(())
}

#[tauri::command]
fn bypass_detection(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("Device not found")?;
    if dev.status != "running" {
        return Err("Device must be running".into());
    }
    let sdk_path = PathBuf::from(config.lock().unwrap().sdk_path.as_ref().ok_or("SDK not configured")?);
    let serial = format!("emulator-{}", dev.port);
    bypass::bypass_detection(&sdk_path, &serial)
}

// ── Cert Installer ──

#[tauri::command]
fn install_cert(
    config: tauri::State<Arc<Mutex<Config>>>,
    store: tauri::State<Arc<DeviceStore>>,
    id: String,
    cert_path: String,
) -> Result<String, String> {
    let dev = store.get(&id).ok_or("未找到这台手机")?;
    if dev.status != "running" || dev.port == 0 {
        return Err("请先启动手机，再安装证书".into());
    }
    let sdk_path = PathBuf::from(
        config.lock().unwrap().sdk_path.as_ref().ok_or("尚未配置 Android SDK 路径")?,
    );
    let serial = format!("emulator-{}", dev.port);
    let cert_file = std::path::Path::new(&cert_path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or("证书路径无效")?;

    // Push cert to /sdcard/ first (no root needed).
    adb_bridge::push(&sdk_path, &serial, &cert_path, &format!("/sdcard/{}", cert_file))
        .map_err(|e| format!("推送证书到手机失败：{}", e))?;

    // Android system CA certs must be named <subject_hash_old>.0.
    let hash = adb_bridge::shell(
        &sdk_path,
        &serial,
        &format!("openssl x509 -subject_hash_old -noout -in /sdcard/{} 2>/dev/null", cert_file),
    )
    .map(|o| o.trim().to_string())
    .unwrap_or_default();
    if !(hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit())) {
        return Err(
            "无法计算证书的 subject hash（手机上 openssl 不可用或证书格式不对，请用 PEM/DER 的 .crt/.pem 证书）"
                .into(),
        );
    }
    let dest_name = format!("{}.0", hash);
    let dest = format!("/system/etc/security/cacerts/{}", dest_name);

    // Path A: adb root + remount (google_apis images).
    let adb_root_ok = matches!(adb_bridge::adb_root(&sdk_path, &serial), Ok(_));
    if adb_root_ok {
        std::thread::sleep(std::time::Duration::from_millis(800));
        let adb = sdk::get_adb_path(&sdk_path);
        let remount_ok = sdk::new_command(&adb)
            .args(["-s", &serial, "remount"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if remount_ok {
            let installed = adb_bridge::shell(
                &sdk_path,
                &serial,
                &format!("cp /sdcard/{} {} && chmod 644 {}", cert_file, dest, dest),
            );
            let _ = adb_bridge::shell(&sdk_path, &serial, "mount -o remount,ro /system");
            if installed.is_ok() {
                let _ = adb_bridge::shell(&sdk_path, &serial, &format!("rm /sdcard/{}", cert_file));
                return Ok(format!(
                    "证书已安装为 {}（adb root 路径）。重启手机或重启目标应用后生效。",
                    dest
                ));
            }
        }
    }

    // Path B: Magisk su (Play Store images rooted via Magisk Root).
    // /system is read-only, so overlay a tmpfs copy of the cacerts
    // dir with the new cert added. Honest limitation: tmpfs overlay
    // lasts until reboot; Android 14+ APEX cacerts may also need the
    // app restarted to pick it up.
    if adb_bridge::has_magisk(&sdk_path, &serial) {
        let script = format!(
            "rm -rf /data/local/tmp/laiyu-cacerts && mkdir -p /data/local/tmp/laiyu-cacerts && \
             cp /system/etc/security/cacerts/* /data/local/tmp/laiyu-cacerts/ && \
             cp /sdcard/{cert} /data/local/tmp/laiyu-cacerts/{dest_name} && \
             chmod 644 /data/local/tmp/laiyu-cacerts/* && \
             mount -t tmpfs tmpfs /system/etc/security/cacerts && \
             cp /data/local/tmp/laiyu-cacerts/* /system/etc/security/cacerts/ && \
             chmod 644 /system/etc/security/cacerts/* && \
             chcon -R u:object_r:system_file:s0 /system/etc/security/cacerts 2>/dev/null; \
             test -f {dest} && echo CERT_OK",
            cert = cert_file,
            dest_name = dest_name,
            dest = dest
        );
        let out = adb_bridge::su_shell(&sdk_path, &serial, &script)
            .map_err(|e| format!("通过 Magisk su 安装证书失败：{}", e))?;
        if out.contains("CERT_OK") {
            let _ = adb_bridge::shell(&sdk_path, &serial, &format!("rm /sdcard/{}", cert_file));
            return Ok(format!(
                "证书已安装为 {}（Magisk su 路径）。注意：这是本次运行的临时挂载，重启手机后需要重新安装；重启目标应用后生效。",
                dest
            ));
        }
        return Err(format!(
            "通过 Magisk su 安装证书未确认成功，输出：{}",
            out.trim()
        ));
    }

    Err(format!(
        "安装系统证书需要 Root：这台手机既不支持 adb root（Play Store 镜像会拒绝），也未检测到 Magisk。{}",
        magisk_root::ROOT_GUIDANCE
    ))
}

fn main() {
    // Rebrand migration: %APPDATA%\enmulator -> %APPDATA%\laiyu (etc.),
    // before anything creates/loads the new directories.
    paths::migrate_legacy_dirs();
    // Copy default profiles on first run
    paths::ensure_default_profiles();

    let config_path = paths::config_file();
    let mut cfg = config::load(&config_path);

    // Auto-detect SDK on first run if not already configured
    if cfg.sdk_path.is_none() {
        if let Some(detected) = sdk::detect_sdk() {
            cfg.sdk_path = Some(detected.to_string_lossy().to_string());
            config::save(&config_path, &cfg);
        }
    }

    // Use the configured devices_dir, or fall back to platform data dir.
    // If the user changed it in settings, move the existing device data to
    // the new location first (copy-verify-then-remove; never overwrites).
    let devices_dir = effective_devices_dir(&cfg);
    if let Some(from) = cfg.pending_devices_migration_from.clone() {
        let from_path = PathBuf::from(&from);
        if paths::migrate_dir_contents(&from_path, &devices_dir) {
            cfg.pending_devices_migration_from = None;
            config::save(&config_path, &cfg);
        }
    }

    let running_emulators = cfg
        .sdk_path
        .as_ref()
        .map(|path| EmulatorStore::discover_running(&PathBuf::from(path.as_str())))
        .unwrap_or_default();
    let store = Arc::new(DeviceStore::new(devices_dir.clone(), &running_emulators));
    // Rewrite ~/.android/avd/<name>.ini pointers to the current data
    // location so phones still start after a data-directory move.
    for dev in store.list() {
        let avd_dir = devices_dir.join(&dev.id);
        if avd_dir.is_dir() {
            let _ = avd_manager::register_avd_at_path(&dev.avd_name, &avd_dir);
        }
    }
    let existing = store.list();
    let emu_store = Arc::new(EmulatorStore::new(&existing));
    let rec_store = Arc::new(RecordingStore::new());
    let logcat_store = Arc::new(LogcatStore::new());
    let proxy_store = Arc::new(ProxyStore::new(paths::proxies_file()));

    // Shared mutable config — same Arc used by both the Tauri commands and the REST API
    let shared_config: Arc<Mutex<Config>> = Arc::new(Mutex::new(cfg));

    let api_state = Arc::new(api_server::AppState {
        device_store: store.clone(),
        emulator_store: emu_store.clone(),
        config: shared_config.clone(),
        proxy_store: proxy_store.clone(),
        rec_store: rec_store.clone(),
    });

    // Auto-start REST API server if configured
    {
        let c = shared_config.lock().unwrap();
        if c.auto_start_api {
            let port = c.api_server_port;
            drop(c);
            let _ = api_server::start_api_server(api_state.clone(), port);
        }
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(shared_config)
        .manage(config_path)
        .manage(store)
        .manage(emu_store)
        .manage(rec_store)
        .manage(logcat_store)
        .manage(api_state)
        .manage(proxy_store)
        .invoke_handler(tauri::generate_handler![
            get_host_arch,
            detect_sdk_cmd,
            list_available_images_cmd,
            install_system_image_cmd,
            list_devices,
            set_device_remark,
            create_device,
            get_devices_disk_free,
            delete_device,
            clone_device,
            start_device,
            stop_device,
            restart_device,
            check_device_alive,
            sync_device_statuses,
            batch_start,
            batch_stop,
            batch_delete,
            adb_shell,
            install_apk,
            set_device_proxy,
            get_device_proxy,
            test_device_proxy,
            get_perf_state,
            set_device_perf,
            enable_proxy,
            list_profiles,
            create_profile,
            delete_profile,
            apply_profile,
            set_device_identity,
            start_screen_record,
            stop_screen_record,
            clipboard_sync,
            gps_set,
            logcat_start,
            logcat_stop,
            start_api_server,
            stop_api_server,
            get_config,
            set_sdk_path,
            update_config,
            list_device_templates,
            list_files,
            pull_file,
            push_file,
            set_device_extras,
            toggle_root,
            toggle_writable_system,
            root_with_magisk,
            resume_magisk_verification,
            remove_magisk_root,
            install_magisk_apk,
            hide_root,
            imei_module_status,
            install_imei_module,
            install_play_store,
            play_sign_in_diagnostics,
            gmail_repair_diagnostics,
            play_enter_fallback_pin,
            play_clear_lock_credential,
            play_fingerprint_auth,
            take_screenshot,
            bypass_detection,
            install_cert,
            list_host_files,
        ])
        .run(tauri::generate_context!())
        .expect("error while running LaiyuPhone");
}
