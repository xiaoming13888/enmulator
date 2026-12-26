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
const START_GRACE: Duration = Duration::from_secs(3);

/// Run a command best-effort with a hard timeout (beta.143 guest
/// sync before power-off). Output is discarded; on timeout the
/// child is killed so callers never hang on a wedged guest/adb.
fn run_with_timeout(program: &PathBuf, args: &[&str], timeout: Duration) {
    let mut child = match sdk::new_command(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return,
    };
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}


/// Emulator command-line arguments (pure, unit-tested). The
/// per-device patched ramdisk is passed with `-ramdisk` only when
/// the device has Magisk Root enabled and the file exists — the
/// caller decides; this function just wires it through.
/// Everything one launch needs (beta.132: perf + log dir added).
pub struct LaunchOptions<'a> {
    pub headless: bool,
    pub ramdisk: Option<&'a PathBuf>,
    pub http_proxy: Option<&'a str>,
    /// beta.157: local DNS forwarder address for `-dns-server`
    /// (Some("127.0.0.1") only when the proxy + DNS forwarder
    /// are running; None = host-default DNS, unchanged).
    pub dns_server: Option<&'a str>,
    pub perf: crate::device::PerfSettings,
    /// Device data dir: receives emulator.log (launch args with
    /// proxy credentials redacted + emulator stderr).
    pub device_dir: Option<PathBuf>,
}

impl Default for LaunchOptions<'_> {
    fn default() -> Self {
        Self {
            headless: true,
            ramdisk: None,
            http_proxy: None,
            dns_server: None,
            perf: crate::device::PerfSettings::defaults_for_host(0, 4),
            device_dir: None,
        }
    }
}

/// Redact credentials in a `-http-proxy` URL for logs:
/// `http://user:pass@host:port` -> `http://***@host:port`.
pub fn redact_proxy_url(url: &str) -> String {
    if let Some(scheme_end) = url.find("://") {
        let rest = &url[scheme_end + 3..];
        if let Some(at) = rest.rfind('@') {
            return format!("{}://***@{}", &url[..scheme_end], &rest[at + 1..]);
        }
    }
    url.to_string()
}

/// Launch args with the proxy URL redacted, for emulator.log.
pub fn redacted_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            out.push(redact_proxy_url(arg));
            redact_next = false;
        } else {
            redact_next = arg == "-http-proxy";
            out.push(arg.clone());
        }
    }
    out
}

pub fn emulator_args(
    avd_name: &str,
    port: u16,
    headless: bool,
    ramdisk: Option<&PathBuf>,
    http_proxy: Option<&str>,
    dns_server: Option<&str>,
    perf: &crate::device::PerfSettings,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-avd".into(),
        avd_name.to_string(),
        "-port".into(),
        port.to_string(),
    ];
    if let Some(rd) = ramdisk {
        args.push("-ramdisk".into());
        args.push(rd.to_string_lossy().to_string());
    }
    // Per-device proxy (beta.131): the emulator's -http-proxy is the
    // only route that supports proxy authentication; SOCKS5 is fed
    // through LaiyuPhone's local HTTP->SOCKS5 forwarder, so this is
    // always an http:// URL here. Applied at launch: changing the
    // proxy requires a phone restart (UI says so).
    if let Some(proxy) = http_proxy {
        args.push("-http-proxy".into());
        args.push(proxy.to_string());
    }
    // beta.157: guest DNS bypasses -http-proxy (UDP to the host
    // resolver, blocked/polluted = DNS_PROBE_FINISHED_NO_INTERNET
    // before any CONNECT). Point the emulator's virtual DNS at
    // LaiyuPhone's local DNS forwarder, which resolves through
    // the proxy upstream. Only passed when that forwarder is
    // actually running; proxy-off launches are unchanged.
    // beta.158: kept, but no longer the only layer — the
    // forwarder binds 0.0.0.0:53 and the guest resolver is
    // also forced to 10.0.2.2 after boot (beta.157 got zero
    // guest queries through this arg alone).
    if let Some(dns) = dns_server {
        args.push("-dns-server".into());
        args.push(dns.to_string());
    }
    // Performance (beta.132): explicit GPU/RAM/cores instead of
    // silently inheriting AVD config. `-gpu host` uses the host
    // GPU (gfxstream); with `-no-window` rendering is offscreen
    // but still host-accelerated in current emulator builds — it
    // does not fall back to CPU SwiftShader unless host GL is
    // unavailable, which emulator.log now records. "software"
    // (swiftshader_indirect) is the CPU path, only for broken
    // host drivers.
    let perf = perf.clamped();
    args.push("-gpu".into());
    args.push(perf.gpu_arg().into());
    args.push("-memory".into());
    args.push(perf.ram_mb.to_string());
    args.push("-cores".into());
    args.push(perf.cpu_cores.to_string());
    if headless {
        args.push("-no-window".into());
        // No window to show, and no audio device to grab
        // (avoids the emulator seizing the mic / Bluetooth headset).
        args.push("-no-audio".into());
    }
    args.push("-no-boot-anim".into());
    // Cold boot every time: a snapshot would restore the pre-root
    // kernel/ramdisk state and silently undo Magisk, and would
    // also freeze identity/proxy launch state. Quickboot stays
    // OFF deliberately (beta.132 audit): boot speed is traded for
    // root/identity/proxy correctness; UI perf section says so.
    args.push("-no-snapshot-save".into());
    args.push("-no-snapshot-load".into());
    // Writable system overlay — required for `adb remount` (overlayfs) so the
    // identity can be persisted into /system/build.prop across reboots.
    args.push("-writable-system".into());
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
    args.push("-feature".into());
    args.push("ModemSimulator".into());
    // beta.166: disable guest Vulkan at launch (official
    // `-feature -Vulkan`). Evidence: Play credential page and
    // fingerprint-enrollment Settings render black on host GPU
    // even with debug.hwui.renderer=skiagl (that prop only
    // reaches processes started after it is set; Settings/
    // SystemUI may already run skiavk), and software rendering
    // (swiftshader) was already tried 2026-12-25 and was also
    // black in mirroring, so defaulting to swiftshader would
    // only slow the phone without fixing secure pages.
    // Vulkan-off keeps host GL acceleration (gfxstream GL);
    // HWUI/WebView fall back to GL from process start.
    // Tradeoff: apps that require Vulkan fall back or may not
    // run; ordinary apps/Play/Chrome use GL. Takes effect on
    // next stop/start, no data wipe. Repeated -feature (not a
    // comma list) so ModemSimulator above stays explicit.
    args.push("-feature".into());
    args.push("-Vulkan".into());
    // Enable KVM hardware acceleration on Linux
    #[cfg(target_os = "linux")]
    if std::path::Path::new("/dev/kvm").exists() {
        args.push("-accel".into());
        args.push("on".into());
    }
    args
}

/// beta.165: one-line human startup failure for the UI. The raw
/// emulator stdout/stderr (pages of FATAL/artd-style dump, e.g.
/// the 2026-12-26 screenshot whose root cause was one disk-space
/// FATAL line buried in a huge red log) goes ONLY to
/// emulator.log; the user sees the reason and what to do.
/// Pure, unit-tested. Never echoes the raw detail.
pub fn human_startup_failure(detail: &str) -> String {
    let d = detail.to_ascii_lowercase();
    let reason = if d.contains("enough disk space")
        || d.contains("no space left")
        || d.contains("disk full")
        || d.contains("not enough space")
        || d.contains("insufficient storage")
        || d.contains("insufficient space")
    {
        "磁盘空间不足，请清理磁盘后重试"
    } else if d.contains("address already in use")
        || d.contains("could not bind")
        || d.contains("failed to bind")
        || (d.contains("port") && d.contains("in use"))
    {
        "端口被占用，请关闭占用程序或停止其他手机后重试"
    } else if d.contains("lock file")
        || d.contains("already running")
        || d.contains("another emulator")
    {
        "这台手机可能已在运行或残留锁定，请先停止后重试"
    } else if d.contains("hypervisor")
        || d.contains("whpx")
        || d.contains("kvm")
        || d.contains("hvf")
        || d.contains("virtualization")
        || d.contains("acceleration")
    {
        "硬件加速不可用，请开启虚拟化/WHPX 后重试"
    } else if d.contains("permission denied") || d.contains("access denied") {
        "没有权限访问手机文件，请检查文件权限后重试"
    } else if d.contains("no such file")
        || d.contains("cannot find")
        || d.contains("not found")
        || d.contains("missing")
    {
        "系统镜像或文件缺失，请修复/重新下载后重试"
    } else if d.contains("corrupt") {
        "手机数据可能已损坏，请备份后重建这台手机"
    } else if d.contains("cpu architecture") || d.contains("not supported by the qemu") {
        "手机镜像架构与这台电脑不匹配，请换 x86_64 镜像后重试"
    } else if d.contains("panic") {
        "模拟器内部错误（panic），请重试"
    } else {
        "模拟器未能启动，请重试"
    };
    format!("{}。（详情见设备目录 emulator.log）", reason)
}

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

    /// Start an AVD. `ramdisk` is this device's own Magisk-patched
    /// ramdisk (beta.131): when present the emulator boots it via
    /// `-ramdisk` instead of the shared system image's stock one.
    /// External launches (Android Studio) never pass it, so they
    /// boot stock and have no root — by design.
    pub fn start(
        &self,
        sdk_path: &PathBuf,
        avd_name: &str,
        opts: &LaunchOptions,
    ) -> Result<u16, String> {
        let headless = opts.headless;
        let ramdisk = opts.ramdisk;
        let http_proxy = opts.http_proxy;
        // beta.141 pre-start checks: AVD ini/config/sysdir, stale
        // lock cleanup, disk-space warning (Delta_Device lesson).
        let mut preflight_warnings: Vec<String> = Vec::new();
        if let Some(dir) = &opts.device_dir {
            if dir.join("config.ini").exists() {
                preflight_warnings =
                    crate::avd_manager::preflight_start(sdk_path, avd_name, dir)?;
            }
        }
        let emulator = sdk::get_emulator_path(sdk_path);
        let port = {
            let mut p = self.next_port.lock().unwrap();
            let current = *p;
            *p += 2;
            current
        };

        let args = emulator_args(avd_name, port, headless, ramdisk, http_proxy, opts.dns_server, &opts.perf);
        // Launch observability (beta.132): full args (proxy
        // credentials redacted) + stderr go to <device dir>/
        // emulator.log. beta.131 discarded stderr after the grace
        // period, hiding GPU/accel fallback warnings.
        let log_path = opts.device_dir.as_ref().map(|d| d.join("emulator.log"));
        if let Some(path) = &log_path {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(
                path,
                format!(
                    "模拟器启动日志（{}）\n命令：{} {}\n",
                    chrono::Utc::now().to_rfc3339(),
                    emulator.display(),
                    redacted_args(&args).join(" ")
                ),
            );
            if !preflight_warnings.is_empty() {
                use std::io::Write as _;
                if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(path) {
                    for w in &preflight_warnings {
                        let _ = writeln!(f, "[启动前检查] {}", w);
                    }
                }
            }
        }
        let mut cmd = sdk::new_command(&emulator);
        cmd.args(&args);
        cmd.envs(crate::magisk_root::build_env(sdk_path));

        // Pipe stderr so an immediate failure (e.g. the QEMU PANIC when an
        // arm64 AVD is started on an x86_64 host) can be surfaced instead
        // of swallowed. Previously stdio was inherited and the exit status
        // was never checked, so clicking Start on such an AVD looked like
        // nothing happened at all.
        cmd.stderr(Stdio::piped());
        // beta.141: capture stdout as well — data-partition/disk
        // failures print there, and discarding it left only the
        // misleading ABI guess in the failure banner.
        cmd.stdout(Stdio::piped());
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
            let mut out_detail = String::new();
            if let Some(mut out_pipe) = child.stdout.take() {
                let _ = out_pipe.read_to_string(&mut out_detail);
            }
            if !out_detail.trim().is_empty() {
                if !detail.trim().is_empty() { detail.push('\n'); }
                detail.push_str(&out_detail);
            }
            if let Some(path) = &log_path {
                use std::io::Write as _;
                if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(path) {
                    let _ = writeln!(f, "[启动后立即退出 {}]\n{}", status, detail);
                }
            }
            let detail = detail.trim();
            if detail.is_empty() {
                return Err(format!(
                    "模拟器启动后立即退出（退出码：{}），stdout/stderr 均无输出。详情见设备目录 emulator.log。",
                    status
                ));
            }
            // beta.165: UI gets a one-line human reason only
            // (disk space -> 磁盘空间不足请清理后重试); the full
            // raw dump is already in emulator.log above, never
            // shown as a huge red log in the UI.
            return Err(human_startup_failure(detail));
        }

        // Still alive past the grace period: drain stderr on a
        // background thread into emulator.log (beta.132; previously
        // discarded) so a full pipe can never block the emulator
        // and GPU/accel warnings stay visible.
        if let Some(mut out_pipe) = child.stdout.take() {
            let log_path_out = log_path.clone();
            std::thread::spawn(move || {
                use std::io::Write as _;
                let mut file = log_path_out.as_ref().and_then(|p| {
                    std::fs::OpenOptions::new().append(true).open(p).ok()
                });
                let mut buf = [0u8; 4096];
                loop {
                    match out_pipe.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Some(f) = file.as_mut() {
                                let _ = f.write_all(&buf[..n]);
                                let _ = f.flush();
                            }
                        }
                    }
                }
            });
        }
        if let Some(mut err_pipe) = child.stderr.take() {
            std::thread::spawn(move || {
                use std::io::Write as _;
                let mut file = log_path.as_ref().and_then(|p| {
                    std::fs::OpenOptions::new().append(true).open(p).ok()
                });
                let mut buf = [0u8; 4096];
                loop {
                    match err_pipe.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Some(f) = file.as_mut() {
                                let _ = f.write_all(&buf[..n]);
                                let _ = f.flush();
                            }
                        }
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
        // beta.143: flush guest writes BEFORE power-off. The old
        // emu-kill + immediate child.kill() was an abrupt power cut:
        // unflushed /data writes (e.g. a just-installed Magisk
        // module) were lost and the module vanished after restart.
        // Best-effort and timeout-bounded so a wedged guest cannot
        // hang the stop/restart path.
        run_with_timeout(
            &adb,
            &["-s", &serial, "shell", "sync; sync /data 2>/dev/null; sync"],
            Duration::from_secs(8),
        );
        let _ = sdk::new_command(&adb)
            .args(["-s", &serial, "emu", "avd", "snapshot", "delete", "default_boot"])
            .output();
        let _ = sdk::new_command(&adb).args(["-s", &serial, "emu", "kill"]).output();
        if let Some(mut child) = self.processes.lock().unwrap().remove(avd_name) {
            // Give the emulator up to ~10s to shut down cleanly
            // (flush disk images) before forcing it.
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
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


/// Hardware-acceleration status from `emulator -accel-check`
/// (WHPX on Windows, KVM on Linux, HVF on macOS). Without accel
/// the phone runs under full CPU emulation (TCG) and is extremely
/// slow — the single most likely cause of "虚拟手机很卡".
/// Returns (accelerated, raw output).
pub fn accel_check(sdk_path: &PathBuf) -> (bool, String) {
    let emulator = sdk::get_emulator_path(sdk_path);
    let mut cmd = sdk::new_command(&emulator);
    cmd.arg("-accel-check")
        .envs(crate::magisk_root::build_env(sdk_path))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let Ok(mut child) = cmd.spawn() else {
        return (false, "无法运行 emulator -accel-check".to_string());
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    return (false, "emulator -accel-check 超时".to_string());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return (false, format!("emulator -accel-check 失败：{}", e)),
        }
    }
    let mut out = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut out);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let mut err = String::new();
        let _ = pipe.read_to_string(&mut err);
        if !err.trim().is_empty() {
            out.push_str(&err);
        }
    }
    (parse_accel_check(&out), out.trim().to_string())
}

/// Parse `emulator -accel-check` output. Pure, unit-tested:
/// exit code 0 + "is installed and usable" = accelerated; the
/// tool prints e.g. "accel:\n0\nWHPX (10.0.19045) is installed
/// and usable." or "accel:\n6\nWHPX is not installed on this
/// machine".
pub fn parse_accel_check(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("is installed and usable")
        || lower.contains("kvm is installed")
        || lower.contains("hvf is installed")
}

/// Chinese guidance when acceleration is unavailable.
pub fn accel_guidance(accelerated: bool) -> String {
    if accelerated {
        "硬件加速已启用（WHPX/KVM/HVF），手机以接近真机速度运行。".to_string()
    } else {
        "未检测到硬件加速：手机正在用纯 CPU 模拟运行，会非常卡。\
         Windows 请开启「Windows 虚拟机监控程序平台」（设置→应用→可选功能→更多 Windows 功能，\
         勾选 Windows Hypervisor Platform 后重启），并确认 BIOS 已开启虚拟化（VT-x/AMD-V）；\
         若装了 VirtualBox/VMware 旧版或杀毒软件占用虚拟化，也会挡住 WHPX。"
            .to_string()
    }
}

/// Animation-scale commands applied after boot (persist in the
/// guest settings DB, so they survive reboots; re-applied each
/// start in case a wipe/reset restored defaults).
pub fn animation_off_commands() -> [&'static str; 3] {
    [
        "settings put global window_animation_scale 0",
        "settings put global transition_animation_scale 0",
        "settings put global animator_duration_scale 0",
    ]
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
    fn human_startup_failure_disk_space_one_line_no_dump() {
        // beta.165 user screenshot: huge red dump, root cause one
        // FATAL disk-space line for avd laiyu_delta_station.
        let dump = format!(
            "{}\nFATAL | Your device does not have enough disk space to run avd laiyu_delta_station\n{}",
            "INFO noise line\n".repeat(200),
            "ERROR more noise\n".repeat(200)
        );
        let msg = human_startup_failure(&dump);
        assert_eq!(msg, "磁盘空间不足，请清理磁盘后重试。（详情见设备目录 emulator.log）");
        assert!(!msg.contains('\n'));
        assert!(!msg.contains("FATAL") && !msg.contains("laiyu_delta_station"));
        assert!(human_startup_failure("No space left on device").contains("磁盘空间不足"));
        // Generic failure: still one short line, raw dump not echoed.
        let g = human_startup_failure(&"x".repeat(5000));
        assert!(!g.contains('\n') && g.chars().count() < 80);
        assert!(human_startup_failure("bind: Address already in use").contains("端口被占用"));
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
        let device_dir = dir.join("device");
        let err = store.start(&sdk, "enmulator_gamma_instance", &LaunchOptions { headless: false, device_dir: Some(device_dir.clone()), ..Default::default() }).unwrap_err();
        // beta.165: UI error is a one-line human reason, no raw
        // dump; the full stderr lives in emulator.log only.
        assert!(!err.contains('\n') && !err.contains("PANIC"), "one-line human error: {}", err);
        assert!(err.contains("架构"), "reason named: {}", err);
        let log = std::fs::read_to_string(device_dir.join("emulator.log")).unwrap();
        assert!(log.contains("PANIC") && log.contains("arm64"), "full detail in log: {}", log);
        assert!(!store.processes.lock().unwrap().contains_key("enmulator_gamma_instance"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_returns_error_without_stderr_when_child_exits_silently() {
        let dir = tmp_dir("start-silent-exit");
        let sdk = fake_emulator_sdk(&dir, "exit 3");
        let store = EmulatorStore::new(&[]);
        let err = store.start(&sdk, "enmulator_silent", &LaunchOptions { headless: false, ..Default::default() }).unwrap_err();
        assert!(err.contains("立即退出"), "silent early exit is still an error: {}", err);
        assert!(!store.processes.lock().unwrap().contains_key("enmulator_silent"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_succeeds_when_emulator_survives_grace_period() {
        let dir = tmp_dir("start-ok");
        let sdk = fake_emulator_sdk(&dir, "sleep 30");
        let store = EmulatorStore::new(&[]);
        let port = store.start(&sdk, "enmulator_healthy", &LaunchOptions { headless: false, ..Default::default() }).unwrap();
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
        let port = store.start(&sdk, "enmulator_headless", &LaunchOptions { headless: true, ..Default::default() }).unwrap();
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
        let port = store.start(&sdk, "enmulator_windowed", &LaunchOptions { headless: false, ..Default::default() }).unwrap();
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

    #[test]
    fn emulator_args_wire_per_device_ramdisk() {
        let rd = PathBuf::from("/data/devices/phone1/ramdisk-magisk.img");
        let perf = crate::device::PerfSettings::defaults_for_host(16384, 8);
        let with = emulator_args("laiyu_phone1", 5554, true, Some(&rd), Some("http://127.0.0.1:18080"), Some("127.0.0.1"), &perf);
        let joined = with.join(" ");
        assert!(joined.contains("-ramdisk /data/devices/phone1/ramdisk-magisk.img"), "{}", joined);
        assert!(joined.contains("-no-snapshot-load"), "cold boot: {}", joined);
        assert!(joined.contains("-no-snapshot-save"), "no snapshot save: {}", joined);
        // beta.151: adb remount overlay needs writable-system on
        // every launch; verity-off itself only survives a guest
        // reboot, not a cold restart (see adb_reboot).
        assert!(joined.contains("-writable-system"), "writable system: {}", joined);
        let without = emulator_args("laiyu_phone1", 5554, true, None, None, None, &perf);
        assert!(joined.contains("-http-proxy http://127.0.0.1:18080"), "{}", joined);
        // beta.157: proxy launch carries local DNS; proxy-off
        // launch has neither -http-proxy nor -dns-server.
        assert!(joined.contains("-dns-server 127.0.0.1"), "{}", joined);
        assert!(!without.iter().any(|a| a == "-http-proxy"));
        assert!(!without.iter().any(|a| a == "-dns-server"));
        assert!(!without.iter().any(|a| a == "-ramdisk"));
    }

    #[test]
    fn start_passes_ramdisk_arg_when_given() {
        let dir = tmp_dir("start-ramdisk");
        let args_file = dir.join("args.txt");
        let sdk = fake_emulator_sdk(
            &dir,
            &format!("echo \"$@\" > \"{}\"; sleep 30", args_file.display()),
        );
        let store = EmulatorStore::new(&[]);
        let rd = dir.join("ramdisk-magisk.img");
        let port = store.start(&sdk, "enmulator_rooted", &LaunchOptions { headless: true, ramdisk: Some(&rd), ..Default::default() }).unwrap();
        assert!(port >= 5554);
        let args = std::fs::read_to_string(&args_file).unwrap();
        assert!(
            args.contains(&format!("-ramdisk {}", rd.display())),
            "start must pass -ramdisk <patched>, got: {}",
            args
        );
        let mut child = store
            .processes
            .lock()
            .unwrap()
            .remove("enmulator_rooted")
            .unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn perf_args_and_proxy_redaction() {
        let perf = crate::device::PerfSettings {
            ram_mb: 4096, cpu_cores: 4, gpu_mode: "host".into(),
        };
        let args = emulator_args(
            "laiyu_phone1", 5554, true, None,
            Some("http://alice:s3cret@10.0.2.2:8080"), Some("127.0.0.1"), &perf,
        );
        let joined = args.join(" ");
        assert!(joined.contains("-gpu host"), "{}", joined);
        assert!(joined.contains("-memory 4096"), "{}", joined);
        assert!(joined.contains("-cores 4"), "{}", joined);
        assert!(joined.contains("-no-snapshot-load"), "quickboot stays off: {}", joined);
        // beta.166: Vulkan off, modem simulator still on.
        assert!(joined.contains("-feature ModemSimulator"), "{}", joined);
        assert!(joined.contains("-feature -Vulkan"), "{}", joined);
        // Redacted form never carries credentials.
        let redacted = redacted_args(&args).join(" ");
        assert!(redacted.contains("-http-proxy http://***@10.0.2.2:8080"), "{}", redacted);
        assert!(!redacted.contains("s3cret") && !redacted.contains("alice"));
        assert_eq!(redact_proxy_url("http://127.0.0.1:18080"), "http://127.0.0.1:18080");
        // Software GPU maps to SwiftShader.
        let soft = crate::device::PerfSettings { gpu_mode: "software".into(), ..perf };
        assert!(emulator_args("a", 5554, false, None, None, None, &soft)
            .join(" ").contains("-gpu swiftshader_indirect"));
    }

    #[test]
    fn accel_check_parsing() {
        assert!(parse_accel_check("accel:\n0\nWHPX (10.0.22631) is installed and usable."));
        assert!(!parse_accel_check("accel:\n6\nWHPX is not installed on this machine"));
        assert!(accel_guidance(false).contains("WHPX"));
        assert_eq!(animation_off_commands().len(), 3);
        assert!(animation_off_commands()[0].contains("window_animation_scale 0"));
    }
}
