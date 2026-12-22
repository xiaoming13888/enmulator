//! Laiyu IMEI Magisk/Zygisk module: status + install/update.
//!
//! The module (src-tauri/imei-module/, bundled as laiyu-imei.zip)
//! makes Settings and privileged apps report each phone's own custom
//! IMEI from persist.radio.imei instead of the emulator modem's
//! hardcoded value. It needs Magisk with Zygisk enabled and a reboot
//! after install/update; identity changes afterwards only rewrite the
//! property, no module reinstall.

use crate::adb_bridge;
use crate::paths;
use serde::Serialize;
use std::path::PathBuf;

pub const MODULE_VERSION: &str = "v1.2.5";
pub const MODULE_VERSION_CODE: u32 = 125;
const REMOTE_ZIP: &str = "/data/local/tmp/laiyu-imei.zip";
const MODULE_DIR: &str = "/data/adb/modules/laiyu_imei";
const MODULE_UPDATE_DIR: &str = "/data/adb/modules_update/laiyu_imei";

#[derive(Debug, Clone, Serialize)]
pub struct ImeiModuleStatus {
    pub magisk: bool,
    pub magisk_version: Option<String>,
    /// None = could not read the Magisk settings DB.
    pub zygisk_enabled: Option<bool>,
    pub module_installed: bool,
    pub module_version_code: Option<u32>,
    /// Installed into modules_update: takes effect after reboot.
    pub module_pending_reboot: bool,
    pub module_disabled: bool,
    /// beta.143: exact on-disk state — "installed" / "absent" /
    /// "disabled" / "remove_flag" / "update_flag" / "pending_update".
    pub module_state: String,
    /// beta.143: `ls` of modules/ + modules_update/ (names + flags),
    /// so a screenshot shows the exact on-disk state.
    pub disk_evidence: Option<String>,
    pub bundled_version_code: u32,
    pub needs_update: bool,
    pub prop_imei: String,
    /// IMEI from `service call iphonesubinfo` (may bypass the
    /// client-side intercept; Settings display is authoritative).
    pub telephony_imei: Option<String>,
    pub android_api: Option<u32>,
    pub log_tail: Option<String>,
    /// `magisk --denylist status` output (beta.140 diagnostics).
    pub denylist_status: Option<String>,
    /// logcat LaiyuImei tail (beta.140 diagnostics).
    pub logcat_tail: Option<String>,
    /// Human-readable Chinese summary + next step.
    pub summary: String,
}

/// Parse `versionCode=` out of a Magisk module.prop.
pub fn parse_module_version_code(prop: &str) -> Option<u32> {
    for line in prop.lines() {
        if let Some(v) = line.trim().strip_prefix("versionCode=") {
            return v.trim().parse::<u32>().ok();
        }
    }
    None
}

/// Parse `magisk --sqlite "SELECT value FROM settings WHERE key='zygisk'"`
/// output. Magisk prints `value=1` style rows; empty output means the
/// setting was never written (Zygisk off by default).
pub fn parse_zygisk_setting(output: &str) -> Option<bool> {
    let out = output.trim();
    if out.is_empty() {
        return Some(false);
    }
    for line in out.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("value=") {
            return match v.trim() {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            };
        }
        if line == "1" {
            return Some(true);
        }
        if line == "0" {
            return Some(false);
        }
    }
    None
}

/// Extract a comparable major.minor from `magisk -v` output such as
/// "26.4:MAGISK:R" or "28.1". Returns (major, minor).
pub fn parse_magisk_version(output: &str) -> Option<(u32, u32)> {
    let first = output.trim().split(':').next()?.trim();
    let mut parts = first.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts
        .next()
        .map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>())
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    Some((major, minor))
}

pub fn needs_update(installed_version_code: Option<u32>) -> bool {
    match installed_version_code {
        None => true,
        Some(code) => code < MODULE_VERSION_CODE,
    }
}

/// Android 15+ needs Magisk 27+ for Zygisk. LaiyuPhone bundles
/// Magisk 30.6 (core + app), so a too-old resident Magisk means the
/// phone was rooted by something else — re-running Magisk Root
/// re-patches it with the bundled 30.6. Warn instead of silently
/// failing; never tell the user to update inside the Magisk app.
pub fn magisk_too_old_for_android(
    magisk_version: Option<(u32, u32)>,
    android_api: Option<u32>,
) -> bool {
    match (magisk_version, android_api) {
        (Some((major, _)), Some(api)) => api >= 35 && major < 27,
        _ => false,
    }
}

/// beta.144: identity.txt in the module dir is the authoritative
/// value channel — the module's root companion serves it to the hook
/// because com.android.phone cannot read persist.radio.* itself
/// (SELinux property context; beta.143 passed through empty).
/// Written on every identity apply, sync'd so an abrupt power-off
/// cannot lose it. Best-effort: returns a short Chinese note for the
/// apply result message, never fails the apply. Only writes when
/// the module dir exists (never create a bare module dir Magisk
/// would trip over).
pub fn write_identity_file(
    sdk_path: &PathBuf,
    serial: &str,
    imei: Option<&str>,
    imei2: Option<&str>,
    meid: Option<&str>,
    phone: Option<&str>,
    operator_name: Option<&str>,
    sim_serial: Option<&str>,
) -> String {
    // Values land in a root shell script: keep only identifier chars
    // (unicode alphanumeric so a Chinese operator name survives;
    // quotes/backslash/newline never do). beta.147: operator_name /
    // sim_serial feed the synthesized subscription's carrier name
    // and ICCID.
    let clean = |v: Option<&str>| -> String {
        v.unwrap_or("")
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '+' | '*' | '#' | ' ' | '-' | '.' | '&'))
            .collect::<String>()
            .trim()
            .to_string()
    };
    let script = format!(
        "if [ -d {dir} ]; then printf 'imei={imei}\\nimei2={imei2}\\nmeid={meid}\\nphone={phone}\\noperator_name={operator_name}\\nsim_serial={sim_serial}\\n' > {dir}/identity.txt && chmod 0644 {dir}/identity.txt && sync && echo LAIYU_IDENTITY_FILE_OK; else echo LAIYU_IDENTITY_FILE_NO_MODULE; fi",
        dir = MODULE_DIR,
        imei = clean(imei),
        imei2 = clean(imei2),
        meid = clean(meid),
        phone = clean(phone),
        operator_name = clean(operator_name),
        sim_serial = clean(sim_serial),
    );
    let out = adb_bridge::su_shell(sdk_path, serial, &script)
        .or_else(|_| adb_bridge::shell(sdk_path, serial, &script));
    match out {
        Ok(o) if o.contains("LAIYU_IDENTITY_FILE_OK") => {
            "identity.txt 已写入模块目录并 sync".to_string()
        }
        Ok(o) if o.contains("NO_MODULE") => {
            "IMEI 模块未安装，identity.txt 未写（装模块时会自动从属性生成）".to_string()
        }
        Ok(o) => format!("identity.txt 写入结果不明：{}", o.trim()),
        Err(e) => format!("identity.txt 写入失败（{}），模块将回退读属性", e.trim()),
    }
}

fn su_cat(sdk_path: &PathBuf, serial: &str, path: &str) -> Option<String> {
    adb_bridge::su_shell(sdk_path, serial, &format!("cat {} 2>/dev/null", path))
        .ok()
        .filter(|s| !s.trim().is_empty())
}

fn su_test(sdk_path: &PathBuf, serial: &str, path: &str) -> bool {
    adb_bridge::su_shell(
        sdk_path,
        serial,
        &format!("test -e {} && echo 1 || echo 0", path),
    )
    .map(|o| o.trim() == "1")
    .unwrap_or(false)
}

pub fn status(sdk_path: &PathBuf, serial: &str) -> ImeiModuleStatus {
    let magisk = adb_bridge::has_magisk(sdk_path, serial);
    let magisk_version_raw = if magisk {
        adb_bridge::shell(sdk_path, serial, "su -c 'magisk -v'")
            .ok()
            .map(|o| o.trim().to_string())
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let magisk_version = magisk_version_raw
        .as_deref()
        .and_then(parse_magisk_version);

    let zygisk_enabled = if magisk {
        // Same temp-script trick as magisk_enable_zygisk: avoids
        // nested quoting of the SQL single quotes.
        let script =
            "magisk --sqlite \"SELECT value FROM settings WHERE key='zygisk'\"";
        let local = std::env::temp_dir().join("laiyu_zygisk_query.sh");
        let query = std::fs::write(&local, script).ok().and_then(|_| {
            let pushed = adb_bridge::push(
                sdk_path,
                serial,
                &local.to_string_lossy(),
                "/data/local/tmp/laiyu_zygisk_query.sh",
            );
            let _ = std::fs::remove_file(&local);
            pushed.ok().and_then(|_| {
                adb_bridge::su_shell(
                    sdk_path,
                    serial,
                    "sh /data/local/tmp/laiyu_zygisk_query.sh",
                )
                .ok()
            })
        });
        query.as_deref().and_then(parse_zygisk_setting)
    } else {
        None
    };

    let installed_prop = if magisk {
        su_cat(sdk_path, serial, &format!("{}/module.prop", MODULE_DIR))
    } else {
        None
    };
    let pending_prop = if magisk {
        su_cat(
            sdk_path,
            serial,
            &format!("{}/module.prop", MODULE_UPDATE_DIR),
        )
    } else {
        None
    };
    let module_pending_reboot = pending_prop.is_some();
    let module_version_code = pending_prop
        .as_deref()
        .and_then(parse_module_version_code)
        .or_else(|| {
            installed_prop
                .as_deref()
                .and_then(parse_module_version_code)
        });
    let module_installed = installed_prop.is_some() || pending_prop.is_some();
    let flag_disable = magisk && su_test(sdk_path, serial, &format!("{}/disable", MODULE_DIR));
    let flag_remove = magisk && su_test(sdk_path, serial, &format!("{}/remove", MODULE_DIR));
    let flag_update = magisk && su_test(sdk_path, serial, &format!("{}/update", MODULE_DIR));
    let module_disabled = flag_disable || flag_remove;
    // beta.143: name the exact on-disk state. beta.142's install went
    // through Magisk's modules_update staging; an abrupt power-off
    // lost the staging while the update flag survived, Magisk dropped
    // the module at boot, and status could only say "未安装" with no
    // evidence of what was actually on disk.
    let module_state = if flag_remove {
        "remove_flag"
    } else if flag_disable {
        "disabled"
    } else if module_pending_reboot {
        "pending_update"
    } else if flag_update {
        "update_flag"
    } else if installed_prop.is_some() {
        "installed"
    } else {
        "absent"
    }
    .to_string();
    let disk_evidence = if magisk {
        adb_bridge::su_shell(
            sdk_path,
            serial,
            "echo '[modules]'; ls /data/adb/modules 2>&1;              echo '[modules/laiyu_imei]'; ls -a /data/adb/modules/laiyu_imei 2>&1;              echo '[modules_update]'; ls /data/adb/modules_update 2>&1;              echo '[modules_update/laiyu_imei]'; ls -a /data/adb/modules_update/laiyu_imei 2>&1",
        )
        .ok()
        .map(|o| o.trim().to_string())
        .filter(|o| !o.is_empty())
    } else {
        None
    };

    let prop_imei = adb_bridge::getprop(sdk_path, serial, "persist.radio.imei")
        .unwrap_or_default();
    let telephony_imei = adb_bridge::telephony_imei(sdk_path, serial);
    let android_api = adb_bridge::getprop(sdk_path, serial, "ro.build.version.sdk")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok());
    let log_tail = if magisk {
        adb_bridge::su_shell(
            sdk_path,
            serial,
            &format!("tail -n 40 {}/imei.log 2>/dev/null", MODULE_DIR),
        )
        .ok()
        .filter(|s| !s.trim().is_empty())
    } else {
        None
    };
    let denylist_status = if magisk {
        adb_bridge::su_shell(sdk_path, serial, "magisk --denylist status 2>&1")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let logcat_tail = if magisk {
        adb_bridge::su_shell(
            sdk_path,
            serial,
            "logcat -d -s LaiyuImei 2>/dev/null | tail -n 20",
        )
        .ok()
        .filter(|s| !s.trim().is_empty())
    } else {
        None
    };

    let summary = summarize(
        magisk,
        magisk_version,
        zygisk_enabled,
        module_installed,
        module_version_code,
        module_pending_reboot,
        module_disabled,
        &module_state,
        disk_evidence.as_deref(),
        &prop_imei,
        telephony_imei.as_deref(),
        android_api,
        log_tail.as_deref(),
    );

    ImeiModuleStatus {
        magisk,
        magisk_version: magisk_version_raw,
        zygisk_enabled,
        module_installed,
        module_version_code,
        module_pending_reboot,
        module_disabled,
        module_state,
        disk_evidence,
        bundled_version_code: MODULE_VERSION_CODE,
        needs_update: needs_update(module_version_code),
        prop_imei,
        telephony_imei,
        android_api,
        log_tail,
        denylist_status,
        logcat_tail,
        summary,
    }
}

#[allow(clippy::too_many_arguments)]
fn summarize(
    magisk: bool,
    magisk_version: Option<(u32, u32)>,
    zygisk_enabled: Option<bool>,
    module_installed: bool,
    module_version_code: Option<u32>,
    module_pending_reboot: bool,
    module_disabled: bool,
    module_state: &str,
    disk_evidence: Option<&str>,
    prop_imei: &str,
    telephony_imei: Option<&str>,
    android_api: Option<u32>,
    log_tail: Option<&str>,
) -> String {
    if !magisk {
        return format!(
            "未检测到 Magisk：自定义 IMEI 只能写进属性，设置里仍显示模拟器 modem 的固定 IMEI。{}",
            crate::magisk_root::ROOT_GUIDANCE
        );
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some((major, minor)) = magisk_version {
        parts.push(format!("Magisk {}.{}", major, minor));
    } else {
        parts.push("Magisk 已检测到".to_string());
    }
    if magisk_too_old_for_android(magisk_version, android_api) {
        parts.push(
            "警告：当前 Magisk 版本太旧，Android 15+ 的 Zygisk 需要 Magisk 27+。\
             请在手机运行中重新点「Magisk Root」，用内置 Magisk 30.6 重新 Root             （不要在 Magisk App 里更新），否则模块可能不加载"
                .to_string(),
        );
    }
    match zygisk_enabled {
        Some(true) => parts.push("Zygisk 已启用".to_string()),
        Some(false) => parts.push("Zygisk 未启用（安装模块时会自动开启，需重启生效）".to_string()),
        None => parts.push("Zygisk 状态未知".to_string()),
    }
    if module_state == "remove_flag" {
        parts.push("IMEI 模块被标记移除（remove 标记在磁盘上），重启后会被 Magisk 删除：请点「重装 IMEI 模块」直接重装（会清掉标记）再重启".to_string());
    } else if module_state == "disabled" {
        parts.push("IMEI 模块已被禁用（disable 标记在磁盘上）：请点「重装 IMEI 模块」直接重装（会清掉标记）再重启".to_string());
    } else if module_pending_reboot {
        parts.push(format!(
            "IMEI 模块已安装（versionCode {}），重启手机后生效",
            module_version_code.unwrap_or(0)
        ));
    } else if module_installed {
        if needs_update(module_version_code) {
            parts.push(format!(
                "IMEI 模块已安装但版本旧（versionCode {}，内置 {}），建议更新后重启",
                module_version_code.unwrap_or(0),
                MODULE_VERSION_CODE
            ));
        } else {
            parts.push(format!(
                "IMEI 模块已安装（{}，versionCode {}）",
                MODULE_VERSION,
                module_version_code.unwrap_or(0)
            ));
        }
    } else if module_state == "update_flag" {
        parts.push("IMEI 模块目录只剩 update 标记、模块本体不在磁盘上（上次安装的暂存已丢失）：请点「重装 IMEI 模块」直接装入 modules/ 再重启".to_string());
    } else {
        parts.push("IMEI 模块未安装（modules/ 与 modules_update/ 均无 laiyu_imei）：点「安装/更新 IMEI 模块」，装完重启手机".to_string());
    }
    if let Some(ev) = disk_evidence {
        parts.push(format!(
            "磁盘证据（模块状态 {}）：\n{}",
            module_state, ev
        ));
    }
    // beta.140: name the exact stage from the module log instead of
    // a generic "installed" — beta.139 failed silently with no
    // inject lines at all.
    if module_installed && !module_pending_reboot && !module_disabled {
        let log = log_tail.unwrap_or("");
        if !log.contains("inject com.android.phone")
            && !log.contains("inject com.android.settings")
        {
            parts.push(
                "Zygisk 未注入：模块日志没有 inject 记录，钩子没有进入电话/设置进程。\
                 请确认 Zygisk 已开启并重启手机；仍无 inject 时看下方 denylist 与 logcat 诊断"
                    .to_string(),
            );
        } else if log.rfind("pass-through ").map_or(false, |p| {
            log.rfind("rewrite ").map_or(true, |r| p > r)
        }) {
            // beta.144: latest outcome wins — an old rewrite from a
            // previous boot must not mask a current pass-through.
            let last = log
                .lines()
                .rev()
                .find(|l| l.contains("pass-through "))
                .unwrap_or("");
            parts.push(format!(
                "模块已注入，但最近一次是 pass-through（未改写）：{}。\
                 reason=empty 表示模块没读到自定义值：确认已「应用身份」\
                 （会写 identity.txt）且模块为 {}，改完打开设置→关于手机再刷新",
                last.trim(),
                MODULE_VERSION
            ));
        } else if log.contains("rewrite ") {
            parts.push("模块日志已有 rewrite 记录，拦截已生效".to_string());
        } else if log.contains("dex load FAILED") {
            parts.push(
                "模块已注入但 hook.dex 加载失败（见模块日志），拦截未生效".to_string(),
            );
        } else {
            parts.push(
                "模块已注入（有 inject 记录）但尚无 rewrite 记录：打开设置→关于手机后点「刷新状态」再看"
                    .to_string(),
            );
        }
    }
    if prop_imei.is_empty() {
        parts.push("persist.radio.imei 为空：请先在上方填 IMEI 并「应用身份」".to_string());
    } else {
        parts.push(format!("自定义 IMEI 属性 {}", prop_imei));
    }
    if let Some(actual) = telephony_imei {
        if !prop_imei.is_empty() && actual == prop_imei {
            parts.push(format!("系统当前报告 IMEI {}，与自定义一致", actual));
        } else {
            parts.push(format!(
                "service call 回读 IMEI {}，与自定义值不一致（服务端拦截生效后该回读应为自定义值；\
                 请确认已重装模块并重启，且模块日志有 inject + rewrite 记录）",
                actual
            ));
        }
    }
    parts.join("；")
}

/// Locate the bundled module zip (same candidate pattern as NoHello).
pub fn bundled_module_zip() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .unwrap_or_default()
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();
    let mut candidates: Vec<PathBuf> = vec![
        PathBuf::from("../src-tauri/laiyu-imei.zip"),
        PathBuf::from("src-tauri/laiyu-imei.zip"),
        exe_dir.join("laiyu-imei.zip"),
    ];
    if let Some(rd) = paths::resource_dir() {
        candidates.push(rd.join("laiyu-imei.zip"));
    }
    candidates.into_iter().find(|p| p.exists())
}

/// Install or update the module: enable Zygisk, push the bundled zip,
/// then install DETERMINISTICALLY straight into
/// /data/adb/modules/laiyu_imei and `sync` before returning.
///
/// beta.143: do NOT use `magisk --install-module`. That stages into
/// modules_update/ + an `update` flag in modules/, merged at boot.
/// The emulator stop path used to power off abruptly (emu kill +
/// immediate child.kill, no guest sync), which lost the unflushed
/// staging; the flag survived, Magisk dropped the module entirely
/// at boot, and after restart the module was simply gone
/// (Delta_Station beta.142). Direct install + sync leaves nothing
/// pending a boot merge. Reboot is still required for Zygisk
/// injection into phone/settings.
pub fn install(sdk_path: &PathBuf, serial: &str) -> Result<String, String> {
    if !adb_bridge::has_magisk(sdk_path, serial) {
        return Err(format!(
            "未检测到 Magisk，无法安装 IMEI 模块。\n{}",
            crate::magisk_root::ROOT_GUIDANCE
        ));
    }
    let zip = bundled_module_zip().ok_or_else(|| {
        "内置 laiyu-imei.zip 未找到（打包资源缺失），无法安装 IMEI 模块".to_string()
    })?;

    let mut notes: Vec<String> = Vec::new();
    match adb_bridge::magisk_enable_zygisk(sdk_path, serial) {
        Ok(()) => notes.push("Zygisk 已写入开启（重启后生效）".to_string()),
        Err(e) => notes.push(format!(
            "自动开启 Zygisk 失败（{}），请在 Magisk App 设置里手动开启 Zygisk",
            e
        )),
    }

    // beta.142: if denylist enforcement lists phone/settings, Zygisk
    // skips those processes entirely. Remove only our two target
    // packages from the denylist (no-op when not listed).
    for pkg in ["com.android.phone", "com.android.settings"] {
        let _ = adb_bridge::su_shell(
            sdk_path,
            serial,
            &format!("magisk --denylist rm {} 2>/dev/null", pkg),
        );
    }
    notes.push("已确保电话/设置不在 Magisk denylist 中".to_string());

    adb_bridge::push(sdk_path, serial, &zip.to_string_lossy(), REMOTE_ZIP)
        .map_err(|e| format!("推送 IMEI 模块失败：{}", e))?;

    // One root shell script: unzip to a temp dir (Magisk busybox
    // first, then system unzip/toybox), verify the staged prop,
    // replace the module dir in place, clear disable/remove/update
    // flags AND any stale modules_update staging (a leftover staging
    // would merge over this install at boot), restore imei.log,
    // fix perms/context, then sync so an abrupt power-off cannot
    // lose the install. No single quotes inside (su_shell wraps).
    let script = format!(
        "set -e;          MOD={mod_dir}; UPD={upd_dir}; STAGE=/data/local/tmp/laiyu-imei-stage;          rm -rf $STAGE; mkdir -p $STAGE;          if [ -x /data/adb/magisk/busybox ]; then /data/adb/magisk/busybox unzip -o {zip} -d $STAGE >/dev/null;          elif command -v busybox >/dev/null 2>&1; then busybox unzip -o {zip} -d $STAGE >/dev/null;          elif command -v unzip >/dev/null 2>&1; then unzip -o {zip} -d $STAGE >/dev/null;          else toybox unzip -o {zip} -d $STAGE >/dev/null; fi;          test -f $STAGE/module.prop;          grep -q versionCode={code} $STAGE/module.prop;          if [ -f $MOD/imei.log ]; then cp $MOD/imei.log /data/local/tmp/laiyu-imei.log.bak; fi;          if [ -f $MOD/identity.txt ]; then cp $MOD/identity.txt /data/local/tmp/laiyu-identity.txt.bak; fi;          rm -rf $MOD $UPD; mkdir -p /data/adb/modules; mv $STAGE $MOD;          rm -f $MOD/disable $MOD/remove $MOD/update;          if [ -f /data/local/tmp/laiyu-imei.log.bak ]; then cp /data/local/tmp/laiyu-imei.log.bak $MOD/imei.log; rm -f /data/local/tmp/laiyu-imei.log.bak; fi;          if [ -f /data/local/tmp/laiyu-identity.txt.bak ]; then cp /data/local/tmp/laiyu-identity.txt.bak $MOD/identity.txt; rm -f /data/local/tmp/laiyu-identity.txt.bak; fi;          if ! grep -q ^imei=. $MOD/identity.txt 2>/dev/null; then PI=$(getprop persist.radio.imei); if [ -n \"$PI\" ]; then printf 'imei=%s\\nimei2=%s\\nmeid=%s\\nphone=%s\\noperator_name=%s\\nsim_serial=%s\\n' \"$PI\" \"$(getprop persist.radio.imei2)\" \"$(getprop persist.radio.meid)\" \"$(getprop gsm.sim.phone_number)\" \"$(getprop gsm.sim.operator.alpha)\" \"$(getprop gsm.sim.serial)\" > $MOD/identity.txt; fi; fi;          chown -R 0:0 $MOD;          find $MOD -type d -exec chmod 0755 {{}} +;          find $MOD -type f -exec chmod 0644 {{}} +;          chmod 0755 $MOD/*.sh $MOD/META-INF/com/google/android/update-binary 2>/dev/null || true;          chcon -R u:object_r:system_file:s0 $MOD 2>/dev/null || true;          sync; sync /data 2>/dev/null || true; sync;          echo LAIYU_IMEI_INSTALLED; cat $MOD/module.prop; ls -a $MOD",
        mod_dir = MODULE_DIR,
        upd_dir = MODULE_UPDATE_DIR,
        zip = REMOTE_ZIP,
        code = MODULE_VERSION_CODE,
    );
    let out = adb_bridge::su_shell(sdk_path, serial, &script)
        .map_err(|e| format!("直接安装 IMEI 模块到 {} 失败：{}", MODULE_DIR, e))?;
    if !out.contains("LAIYU_IMEI_INSTALLED") {
        return Err(format!(
            "IMEI 模块直接安装未完成（无完成标记），设备输出：{}",
            out.trim()
        ));
    }

    // Read back from modules/ itself (never modules_update): the
    // exact directory Magisk loads at boot.
    let installed = su_cat(sdk_path, serial, &format!("{}/module.prop", MODULE_DIR));
    let installed_code = installed.as_deref().and_then(parse_module_version_code);
    match installed_code {
        Some(code) if code >= MODULE_VERSION_CODE => {
            notes.push(format!(
                "IMEI 模块 {}（versionCode {}）已直接装入 {} 并 sync 落盘（不走 modules_update 暂存）",
                MODULE_VERSION, code, MODULE_DIR
            ));
        }
        other => {
            let evidence = adb_bridge::su_shell(
                sdk_path,
                serial,
                "ls -a /data/adb/modules/laiyu_imei 2>&1; ls -a /data/adb/modules_update/laiyu_imei 2>&1",
            )
            .unwrap_or_default();
            return Err(format!(
                "IMEI 模块安装后从 {} 回读 versionCode {:?}，与内置 {} 不符。磁盘证据：{}；安装输出：{}",
                MODULE_DIR,
                other,
                MODULE_VERSION_CODE,
                evidence.trim(),
                out.trim()
            ));
        }
    }

    Ok(format!(
        "{}。\n⚠️ 必须重启手机后才生效（点手机顶部的「重启」按钮）：\
         Zygisk 在开机时注入设置/电话进程。重启后先点「刷新状态」确认模块仍在（{}），\
         再「应用身份」，到设置→关于手机看 IMEI；之后改 IMEI 只需「应用身份」，不用重装模块。",
        notes.join("；"),
        MODULE_VERSION
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_module_version_code_reads_prop() {
        let prop = "id=laiyu_imei\nname=Laiyu IMEI\nversion=v1.0.0\nversionCode=100\n";
        assert_eq!(parse_module_version_code(prop), Some(100));
        assert_eq!(parse_module_version_code("id=x\n"), None);
        assert_eq!(parse_module_version_code("versionCode=abc\n"), None);
    }

    #[test]
    fn parse_zygisk_setting_formats() {
        assert_eq!(parse_zygisk_setting("value=1\n"), Some(true));
        assert_eq!(parse_zygisk_setting("value=0\n"), Some(false));
        assert_eq!(parse_zygisk_setting(""), Some(false));
        assert_eq!(parse_zygisk_setting("garbage"), None);
    }

    #[test]
    fn parse_magisk_version_formats() {
        assert_eq!(parse_magisk_version("26.4:MAGISK:R"), Some((26, 4)));
        assert_eq!(parse_magisk_version("28.1\n"), Some((28, 1)));
        assert_eq!(parse_magisk_version("30.7"), Some((30, 7)));
        assert_eq!(parse_magisk_version(""), None);
    }

    #[test]
    fn needs_update_compares_version_code() {
        assert!(needs_update(None));
        assert!(needs_update(Some(MODULE_VERSION_CODE - 1)));
        assert!(!needs_update(Some(MODULE_VERSION_CODE)));
        assert!(!needs_update(Some(MODULE_VERSION_CODE + 1)));
    }

    #[test]
    fn magisk_too_old_only_for_android15_plus() {
        assert!(magisk_too_old_for_android(Some((26, 4)), Some(35)));
        assert!(!magisk_too_old_for_android(Some((26, 4)), Some(34)));
        assert!(!magisk_too_old_for_android(Some((28, 1)), Some(35)));
        assert!(!magisk_too_old_for_android(None, Some(35)));
        assert!(!magisk_too_old_for_android(Some((26, 4)), None));
    }

    #[test]
    fn summarize_without_magisk_gives_root_guidance() {
        let s = summarize(false, None, None, false, None, false, false,
                          "absent", None, "", None, Some(35), None);
        assert!(s.contains("未检测到 Magisk"));
        assert!(s.contains("运行中"), "guidance must say running device: {}", s);
        assert!(!s.contains("停机"), "no contradictory stop-first copy: {}", s);
        assert!(!s.contains("27+"), "no update-to-27+ guidance: {}", s);
    }

    #[test]
    fn summarize_installed_and_matching() {
        let s = summarize(true, Some((28, 1)), Some(true), true,
                          Some(MODULE_VERSION_CODE), false, false,
                          "installed", None,
                          "867400022047199", Some("867400022047199"), Some(35),
                          Some("inject com.android.phone uid=1001\nrewrite iphonesubinfo slot=0"));
        assert!(s.contains("Zygisk 已启用"));
        assert!(s.contains("与自定义一致"));
        assert!(s.contains("拦截已生效"));
    }

    #[test]
    fn summarize_distinguishes_disk_states_with_evidence() {
        // beta.142 Delta_Station: staging lost, update flag left.
        let s = summarize(true, Some((30, 6)), Some(true), false,
                          None, false, false,
                          "update_flag", Some("[modules/laiyu_imei]\n. .. update"),
                          "359468585442771", None, Some(35), None);
        assert!(s.contains("只剩 update 标记"), "{}", s);
        assert!(s.contains("磁盘证据"), "{}", s);
        let s = summarize(true, Some((30, 6)), Some(true), true,
                          Some(MODULE_VERSION_CODE), false, true,
                          "remove_flag", None,
                          "359468585442771", None, Some(35), None);
        assert!(s.contains("标记移除"), "{}", s);
        let s = summarize(true, Some((30, 6)), Some(true), false,
                          None, false, false,
                          "absent", None,
                          "359468585442771", None, Some(35), None);
        assert!(s.contains("均无 laiyu_imei"), "{}", s);
    }

    #[test]
    fn summarize_no_inject_lines_says_zygisk_not_injected() {
        // beta.139 exact state: installed, Zygisk on, log has only
        // post-fs-data lines, readback still stock.
        let s = summarize(true, Some((30, 6)), Some(true), true,
                          Some(MODULE_VERSION_CODE), false, false,
                          "installed", None,
                          "359468585442771", Some("867400022047199"), Some(35),
                          Some("post-fs-data boot\nboot_completed=1"));
        assert!(s.contains("Zygisk 未注入"), "{}", s);
        assert!(s.contains("与自定义值不一致"), "{}", s);
    }
}
