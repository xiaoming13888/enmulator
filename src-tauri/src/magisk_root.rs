//! Magisk Root (beta.131): headless, per-AVD, verified.
//!
//! Replaces the old rootAVD script flow, which patched the *shared*
//! system-image `ramdisk.img` in place, guessed the SDK location
//! (`%LOCALAPPDATA%\Android\Sdk`), exited 0 on file-not-found, and
//! reported success almost unconditionally. The bundled Magisk was
//! also 26.4, whose manual ramdisk patch is broken on Android 15.
//!
//! New flow (all steps logged, every external command timed out):
//!   1. Device must be RUNNING (patching happens inside the guest).
//!   2. Verify the bundled Magisk 30.6 asset (SHA-256 pin + version
//!      read from its own `util_functions.sh`).
//!   3. Copy the *stock* ramdisk (never modified) into the guest
//!      together with the official Magisk 30.6 patch assets extracted
//!      from the APK, build a fake boot image around the decompressed
//!      ramdisk cpio (the FAKEBOOTIMG approach rootAVD's README
//!      requires for Magisk >= 26.x), and run Magisk's official
//!      `boot_patch.sh` headlessly in the guest.
//!   4. Pull the patched ramdisk back into the device's own data
//!      directory (`ramdisk-magisk.img`). The shared system image is
//!      never touched; other phones on the same image are unaffected.
//!   5. Cold-start the emulator with `-ramdisk <patched.img>` (only
//!      LaiyuPhone launches get root; an external launch such as
//!      Android Studio boots the stock ramdisk and has no root).
//!   6. Hard verification: patched hash != stock hash, boot
//!      completed, `su -c 'magisk -v'` reports 30.6. Anything else
//!      is a Chinese error with the log tail — never a fake success.
//!
//! Revoking root = start without `-ramdisk` (see
//! `remove_magisk_root` in main.rs); the patched file is kept.
//!
//! API levels: the same route serves Android 14 (API 34) and
//! Android 15 (API 35) google_apis x86_64 phones — both stock
//! ramdisks are lz4_legacy two-archive cpio (generic + vendor
//! first_stage_ramdisk/fstab.ranchu, no /sdcard entry), verified
//! by host-side patch simulation on the official r14 images
//! (beta.167, user api34 phone could not one-click Root). No
//! API-level gate: Magisk 30.6 patches both.

use crate::paths;
use crate::sdk;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

pub const MAGISK_VERSION: &str = "30.6";
pub const MAGISK_VERSION_CODE: u32 = 30600;
pub const MAGISK_ASSET_NAME: &str = "Magisk-v30.6.apk";
/// SHA-256 of the official topjohnwu/Magisk v30.6 release asset
/// (verified against the GitHub release API digest for v30.6).
pub const MAGISK_ASSET_SHA256: &str =
    "f1ffc3c9a5614c251ba6bada308163acc3c3d844cf01d33f55a8bc151adc34ce";
pub const MAGISK_ASSET_SIZE: u64 = 12_919_431;

/// Patched ramdisk file name inside each device's data directory.
pub const PATCHED_RAMDISK_NAME: &str = "ramdisk-magisk.img";
/// Provenance sidecar written next to the patched ramdisk at patch
/// time (beta.133). A patched file without a valid sidecar is of
/// unknown provenance (e.g. beta.131/132 files) and is re-patched,
/// never blindly reused.
pub const PATCHED_RAMDISK_META_NAME: &str = "ramdisk-magisk.meta";
/// Patched-ramdisk output compression (beta.135): always gzip,
/// aligning with official Magisk avd_patch.sh and the independent
/// `-ramdisk` route. Beta.134 recompressed with the stock method
/// (lz4_legacy on the user's google_apis image) and cold-started
/// core-absent with a complete patch; kernel initramfs gzip
/// support is unconditional, so gzip removes the format variable.
/// The provenance sidecar records this format; a sidecar without
/// it (beta.134 lz4 file) is invalidated and auto re-patched.
pub const PATCHED_RAMDISK_FORMAT: &str = "gzip";
/// Per-device root-flow log file name (path is shown in the UI).
pub const ROOT_LOG_NAME: &str = "magisk-root.log";
/// Legacy fixed guest patch dir (<= beta.135). Kept only as the
/// best-effort cleanup target: beta.135's real-device run aborted
/// before patching because this dir held root-owned files from a
/// previous run (busybox applet symlinks + old patch files) and
/// the shell user could not `rm -rf` them (Permission denied,
/// exit 1). Every run now uses a unique timestamped dir.
pub const GUEST_DIR_LEGACY: &str = "/data/local/tmp/laiyu-magisk-patch";

/// Unique per-run guest patch dir (beta.136). `stamp` is a
/// host-generated uniqueness token (millis + pid); stale
/// root-owned files from earlier runs can never block a new run
/// because nothing is reused or deleted on the critical path.
pub fn guest_patch_dir(stamp: &str) -> String {
    format!("{}-{}", GUEST_DIR_LEGACY, stamp)
}

/// Host-side uniqueness stamp for guest/host temp names.
pub fn unique_stamp() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{}-{}", millis, std::process::id())
}

/// Guest setup command for a unique patch dir (beta.136):
/// best-effort removal of legacy/previous patch dirs FIRST
/// (failure ignored — root-owned stale files answer Permission
/// denied and must never abort the run, the beta.135 failure),
/// then create this run's fresh dir. Exit status is mkdir's.
pub fn guest_patch_setup_cmd(dir: &str) -> String {
    format!(
        "rm -rf {legacy} {legacy}-* 2>/dev/null; mkdir -p {dir}",
        legacy = GUEST_DIR_LEGACY,
        dir = dir
    )
}

/// Unique per-run guest script path (beta.136): fixed names
/// pushed over root-owned leftovers can fail the same way.
pub fn guest_script_path(base: &str, stamp: &str) -> String {
    format!("/data/local/tmp/{}-{}.sh", base, stamp)
}

/// The one canonical guidance text. Every surface (identity panel,
/// IMEI module status, errors) must say the same thing: the phone
/// must be RUNNING, root is per-phone, and it only applies when the
/// phone is started from LaiyuPhone. (beta.130 shipped contradictory
/// "stop the phone first" copy; a test pins this text.)
pub const ROOT_GUIDANCE: &str = "请先启动手机，在手机运行中点「Magisk Root」：\
    它会在运行中的手机里用内置 Magisk 30.6 打补丁，自动冷启动并验证，\
    全程不要关机。Root 只对这台手机生效，且只在从 LaiyuPhone 启动时生效；\
    用 Android Studio 等外部方式启动没有 Root。Play Store 镜像 adb root \
    会被拒绝，但这条路可以。";

pub const NOT_RUNNING_ERROR: &str = "手机没有运行，无法执行 Magisk Root。\
    请先启动手机，等开机完成后在手机运行中再点「Magisk Root」\
    （补丁是在运行中的手机里打的，不要先停机）。";

// ── SHA-256 (small, dependency-free; asset pin verification) ──

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(v);
        }
    }
    h.iter().map(|v| format!("{:08x}", v)).collect()
}

pub fn file_sha256_hex(path: &Path) -> Result<String, String> {
    let data = std::fs::read(path)
        .map_err(|e| format!("读取文件失败 {}：{}", path.display(), e))?;
    Ok(sha256_hex(&data))
}

// ── Pure helpers (unit-tested) ──

/// Environment for every external command in the root flow: the
/// *configured* SDK (never a guessed default like the old
/// `%LOCALAPPDATA%\Android\Sdk`), with platform-tools on PATH.
pub fn build_env(sdk_path: &Path) -> Vec<(String, String)> {
    let sep = if cfg!(target_os = "windows") { ";" } else { ":" };
    let old_path = std::env::var("PATH").unwrap_or_default();
    let path = format!(
        "{}{}{}{}{}",
        sdk_path.join("platform-tools").display(),
        sep,
        sdk_path.join("emulator").display(),
        sep,
        old_path
    );
    vec![
        ("ANDROID_HOME".to_string(), sdk_path.to_string_lossy().to_string()),
        ("ANDROID_SDK_ROOT".to_string(), sdk_path.to_string_lossy().to_string()),
        ("PATH".to_string(), path),
    ]
}

/// Every adb invocation in the root flow is pinned to one serial.
pub fn adb_args(serial: &str, rest: &[&str]) -> Vec<String> {
    let mut args = vec!["-s".to_string(), serial.to_string()];
    args.extend(rest.iter().map(|s| s.to_string()));
    args
}

/// Ramdisk compression from the file magic. Returns the
/// `magiskboot compress=<method>` name, `None` for an uncompressed
/// cpio, and Err for anything we cannot faithfully reproduce.
pub fn ramdisk_compression(magic: &[u8]) -> Result<Option<&'static str>, String> {
    let starts = |pat: &[u8]| magic.len() >= pat.len() && &magic[..pat.len()] == pat;
    if starts(&[0x02, 0x21, 0x4c, 0x18]) {
        Ok(Some("lz4_legacy"))
    } else if starts(&[0x1f, 0x8b]) {
        Ok(Some("gzip"))
    } else if starts(&[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00]) {
        Ok(Some("xz"))
    } else if starts(b"070701") || starts(b"070702") {
        Ok(None) // uncompressed newc cpio
    } else {
        Err(format!(
            "无法识别 ramdisk.img 的压缩格式（文件头 {}），已中止，未做任何修改",
            magic.iter().take(8).map(|b| format!("{:02x}", b)).collect::<String>()
        ))
    }
}

/// Minimal Android boot-image (v0) header wrapping a ramdisk cpio —
/// the FAKEBOOTIMG construction rootAVD uses so Magisk's official
/// patcher accepts an emulator ramdisk: magic `ANDROID!`, zero
/// kernel/second/extra, the real ramdisk size, page size 2048.
/// `magiskboot repack <header> fakeboot.img` fills in the ramdisk
/// from `ramdisk.cpio` in the working directory.
pub fn fake_boot_header(ramdisk_cpio_size: u64) -> [u8; 40] {
    let mut hdr = [0u8; 40];
    hdr[0..8].copy_from_slice(b"ANDROID!");
    // 8..16 kernel_size + kernel_addr = 0
    hdr[16..20].copy_from_slice(&(ramdisk_cpio_size as u32).to_le_bytes());
    // 20..36 ramdisk_addr/second_size/second_addr/tags_addr = 0
    hdr[36..40].copy_from_slice(&2048u32.to_le_bytes());
    hdr
}

/// Parse `MAGISK_VER='30.6'` out of Magisk's util_functions.sh.
pub fn parse_magisk_ver(util_functions: &str) -> Option<String> {
    for line in util_functions.lines() {
        if let Some(rest) = line.trim().strip_prefix("MAGISK_VER=") {
            return Some(rest.trim().trim_matches('\'').trim_matches('"').to_string());
        }
    }
    None
}

/// APK `lib/<abi>` directory for a guest `ro.product.cpu.abi`.
pub fn apk_lib_dir(guest_abi: &str) -> Option<&'static str> {
    match guest_abi.trim() {
        "x86_64" => Some("lib/x86_64"),
        "arm64-v8a" => Some("lib/arm64-v8a"),
        "x86" => Some("lib/x86"),
        "armeabi-v7a" => Some("lib/armeabi-v7a"),
        _ => None,
    }
}

/// The hard success判定. All three must hold; each failure is a
/// distinct Chinese error (the old flow's "exit 0 or output contains
/// Magisk" check is exactly what this replaces).
pub fn verify_root_success(
    stock_sha256: &str,
    patched_sha256: Option<&str>,
    magisk_version_output: Option<&str>,
) -> Result<String, String> {
    let patched = patched_sha256.ok_or("补丁后的 ramdisk 没有生成，Root 失败")?;
    if patched == stock_sha256 {
        return Err("补丁后的 ramdisk 与原版完全相同（哈希未变），说明补丁没有真正打上，Root 失败".into());
    }
    let out = magisk_version_output
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("冷启动后 `su -c 'magisk -v'` 没有返回版本，Root 未生效")?;
    let version = out.split(':').next().unwrap_or("").trim();
    if version != MAGISK_VERSION {
        return Err(format!(
            "冷启动后 Magisk 版本是「{}」，不是内置的 {}，Root 未按预期生效",
            out, MAGISK_VERSION
        ));
    }
    Ok(version.to_string())
}

/// Guest phase A: decompress the stock ramdisk copy, report the cpio
/// patch status and size (host builds the fake-boot header from it).
pub fn guest_phase_a_script(compression: Option<&str>, dir: &str) -> String {
    let decompress = match compression {
        Some(_) => "./magiskboot decompress stock-ramdisk.img ramdisk.cpio || exit 11",
        None => "cp stock-ramdisk.img ramdisk.cpio || exit 11",
    };
    format!(
        "cd {dir} || exit 10\n\
         chmod 755 magiskboot busybox magisk magiskinit 2>/dev/null\n\
         rm -f ramdisk.cpio fakeboot.img new-boot.img patched-ramdisk.img\n\
         {decompress}\n\
         ./magiskboot cpio ramdisk.cpio test\n\
         echo CPIO_STATUS=$?\n\
         echo RAMDISK_CPIO_SIZE=$(stat -c %s ramdisk.cpio)\n",
        dir = dir,
        decompress = decompress
    )
}


/// Guest phase A variant (beta.137): ramdisk.cpio was merged
/// on the host from concatenated archives and pushed directly;
/// only report status + size.
pub fn guest_phase_a_merged_script(dir: &str) -> String {
    format!(
        "cd {dir} || exit 10\n\
         chmod 755 magiskboot busybox magisk magiskinit 2>/dev/null\n\
         test -f ramdisk.cpio || exit 11\n\
         ./magiskboot cpio ramdisk.cpio test\n\
         echo CPIO_STATUS=$?\n\
         echo RAMDISK_CPIO_SIZE=$(stat -c %s ramdisk.cpio)\n",
        dir = dir
    )
}

/// Guest phase B: wrap the cpio in a fake boot image and run
/// Magisk's official boot_patch.sh headlessly, align the
/// `.backup/.magisk` config to the official avd_patch 3 lines,
/// recompress the patched cpio as gzip, and loopback-verify the
/// compressed output (decompress -> cpio test + manifest).
///
/// Manifest (beta.134): `magiskboot cpio ls` lists ONLY top-level
/// entries, non-recursive — beta.133 validated nested payload
/// (overlay.d/sbin/*.xz, .backup/.magisk) against that list and
/// false-killed every complete patch on the user's machine
/// (PATCHED_CPIO_STATUS=1, all Add file lines present). Phase B
/// merges `ls` + `ls overlay.d` + `ls overlay.d/sbin` +
/// `ls .backup`; subdir listings carry full path prefixes.
///
/// beta.138: add an empty top-level `sdcard` file. beta.137
/// evidence: patch correct, magiskinit first stage ran, but the
/// SwitchRoot hijack silently failed because the Android 15
/// google_apis system root has no /sdcard symlink for the mount
/// move to land on; second stage was never hijacked. Magisk
/// init.rs first_stage() checks /sdcard existence and falls back
/// to hexpatch_init_for_second_stage(true) (/system/bin/init ->
/// /data/magiskinit), which does not need the symlink.
///
/// beta.135: boot_patch.sh writes 6 config lines (KEEPVERITY /
/// KEEPFORCEENCRYPT / RECOVERYMODE / VENDORBOOT / PREINITDEVICE /
/// SHA1); official avd_patch writes only KEEPVERITY /
/// KEEPFORCEENCRYPT / PREINITDEVICE. Phase B filters the config
/// to those 3 lines and re-adds it (cpio test stays 1, verified
/// by scripts/repro-magisk-manifest.sh). Output is always gzip
/// (PATCHED_RAMDISK_FORMAT), never the stock method: beta.134's
/// lz4_legacy output cold-started core-absent on the user's
/// machine with a complete patch and `-ramdisk` verifiably
/// passed. Loopback decompress proves the pulled file is a
/// readable patched ramdisk before it ever reaches the host.
pub fn guest_phase_b_script(dir: &str) -> String {
    format!(
        "cd {dir} || exit 10\n\
         chmod 755 magiskboot busybox magisk magiskinit 2>/dev/null\n\
         ./magiskboot repack fakebootheader.img fakeboot.img\n\
         if [ ! -f fakeboot.img ]; then\n\
         echo 'minimal header repack failed, trying padded header'\n\
         truncate -s 2048 fakebootheader.img\n\
         cat ramdisk.cpio >> fakebootheader.img\n\
         sz=$(stat -c %s fakebootheader.img)\n\
         pad=$(( (sz + 2047) / 2048 * 2048 ))\n\
         truncate -s $pad fakebootheader.img\n\
         ./magiskboot repack fakebootheader.img fakeboot.img || exit 12\n\
         fi\n\
         test -f fakeboot.img || exit 12\n\
         mkdir -p applets && ./busybox --install -s applets 2>/dev/null\n\
         export PATH=\"$PWD/applets:$PWD:$PATH\"\n\
         export KEEPVERITY=true KEEPFORCEENCRYPT=true RECOVERYMODE=false\n\
         ./busybox sh boot_patch.sh fakeboot.img || exit 13\n\
         test -f new-boot.img || exit 14\n\
         rm -f ramdisk.cpio\n\
         ./magiskboot unpack new-boot.img || exit 15\n\
         test -f ramdisk.cpio || exit 15\n\
         ./magiskboot cpio ramdisk.cpio \"extract .backup/.magisk config.orig\" >/dev/null 2>&1 || exit 17\n\
         chmod 644 config.orig\n\
         ./busybox grep -E '^(KEEPVERITY|KEEPFORCEENCRYPT|PREINITDEVICE)=' config.orig > config3 || exit 17\n\
         test -s config3 || exit 17\n\
         ./magiskboot cpio ramdisk.cpio \"add 000 .backup/.magisk config3\" || exit 17\n\
         : > sdcard.empty\n\
         ./magiskboot cpio ramdisk.cpio \"add 0644 sdcard sdcard.empty\" || exit 19\n\
         echo SDCARD_TRIGGER_ADDED=1\n\
         ./magiskboot cpio ramdisk.cpio test\n\
         echo PATCHED_CPIO_STATUS=$?\n\
         ./magiskboot cpio ramdisk.cpio ls > manifest.txt 2>&1\n\
         ./magiskboot cpio ramdisk.cpio \"ls overlay.d\" >> manifest.txt 2>&1\n\
         ./magiskboot cpio ramdisk.cpio \"ls overlay.d/sbin\" >> manifest.txt 2>&1\n\
         ./magiskboot cpio ramdisk.cpio \"ls .backup\" >> manifest.txt 2>&1\n\
         ./magiskboot cpio ramdisk.cpio \"ls first_stage_ramdisk\" >> manifest.txt 2>&1\n\
         echo MANIFEST_BEGIN\n\
         cat manifest.txt\n\
         echo MANIFEST_END\n\
         ./magiskboot cpio ramdisk.cpio \"extract .backup/.magisk magisk-config.txt\" >/dev/null 2>&1\n\
         chmod 644 magisk-config.txt 2>/dev/null\n\
         echo MAGISK_CONFIG_BEGIN\n\
         cat magisk-config.txt 2>/dev/null\n\
         echo MAGISK_CONFIG_END\n\
         ./magiskboot cpio ramdisk.cpio \"extract init patched-init\" >/dev/null 2>&1\n\
         echo PATCHED_INIT_SIZE=$(stat -c %s patched-init 2>/dev/null)\n\
         echo MAGISKINIT_SIZE=$(stat -c %s magiskinit 2>/dev/null)\n\
         ./magiskboot compress=gzip ramdisk.cpio patched-ramdisk.img || exit 16\n\
         echo OUTPUT_FORMAT=gzip\n\
         ./magiskboot decompress patched-ramdisk.img loopback.cpio || exit 18\n\
         ./magiskboot cpio loopback.cpio test\n\
         echo LOOPBACK_CPIO_STATUS=$?\n\
         ./magiskboot cpio loopback.cpio ls > loopback-manifest.txt 2>&1\n\
         ./magiskboot cpio loopback.cpio \"ls overlay.d\" >> loopback-manifest.txt 2>&1\n\
         ./magiskboot cpio loopback.cpio \"ls overlay.d/sbin\" >> loopback-manifest.txt 2>&1\n\
         ./magiskboot cpio loopback.cpio \"ls .backup\" >> loopback-manifest.txt 2>&1\n\
         ./magiskboot cpio loopback.cpio \"ls first_stage_ramdisk\" >> loopback-manifest.txt 2>&1\n\
         echo LOOPBACK_MANIFEST_BEGIN\n\
         cat loopback-manifest.txt\n\
         echo LOOPBACK_MANIFEST_END\n\
         echo PATCHED_RAMDISK_SIZE=$(stat -c %s patched-ramdisk.img)\n\
         echo PATCH_OK\n",
        dir = dir
    )
}

pub fn parse_marker(output: &str, marker: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.trim()
            .strip_prefix(marker)
            .map(|v| v.trim().to_string())
    })
}


// ── Root probe classification (beta.132) ──
//
// beta.131 verified with one probe (`su -c 'magisk -v'`) retried 6
// times. On the user's phone that printed the stock toybox error
// `su: invalid uid/gid '-c'` six times and the UI still claimed
// Magisk Root. beta.132 probes four things once, classifies the
// failure, and only retries daemon-not-ready signals.

/// Raw outputs of the four verification probes (stdout+stderr
/// merged per probe, as adb shell reports them).
#[derive(Debug, Clone, Default)]
pub struct RootProbes {
    /// `magisk -v` direct (no su).
    pub magisk_direct: String,
    /// `su -c 'magisk -v'`.
    pub su_magisk: String,
    /// `pidof magiskd` — the only core-presence evidence that
    /// counts (beta.133). `/data/adb` existence / permission
    /// denied proved nothing: on unrooted Android /data/adb is
    /// 0700 root, so `ls /data/adb/magisk` always answered
    /// `Permission denied` and beta.132 misread that as core
    /// present (user's Installed N/A + additional-setup loop).
    pub pidof_magiskd: String,
    /// `ls -l /system/bin/su`.
    pub ls_su: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RootProbeClass {
    /// su works and reports the bundled version.
    Verified,
    /// Magisk daemon is actually running (pidof magiskd) but su
    /// is not usable yet — Magisk App "additional setup"
    /// （附加设置） is pending. Pause and instruct, don't re-patch.
    /// Never classified without daemon evidence (beta.133).
    AdditionalSetupPending,
    /// No Magisk core at all: patched ramdisk did not take effect
    /// (wrong ramdisk, external launch, patch broken).
    CoreAbsent,
    /// Core present, su exists but is denied (Magisk policy /
    /// superuser prompt not granted).
    SuDenied,
    /// su works but reports a different Magisk version.
    WrongVersion(String),
    /// Daemon still starting; the only retryable class.
    DaemonNotReady,
}

impl RootProbeClass {
    pub fn code(&self) -> &'static str {
        match self {
            RootProbeClass::Verified => "verified",
            RootProbeClass::AdditionalSetupPending => "additional_setup_pending",
            RootProbeClass::CoreAbsent => "core_absent",
            RootProbeClass::SuDenied => "su_denied",
            RootProbeClass::WrongVersion(_) => "wrong_version",
            RootProbeClass::DaemonNotReady => "daemon_not_ready",
        }
    }
    pub fn retryable(&self) -> bool {
        matches!(self, RootProbeClass::DaemonNotReady)
    }
    /// One clear Chinese instruction/summary per class.
    pub fn summary(&self) -> String {
        match self {
            RootProbeClass::Verified => {
                format!("Magisk {} 已验证（su 可用）", MAGISK_VERSION)
            }
            RootProbeClass::AdditionalSetupPending => {
                "Magisk 核心已在手机里，但还需要完成「附加设置」：请打开手机里的 Magisk App，\
                 按提示点「确定/重启」完成附加设置；完成后回到 LaiyuPhone 点「继续验证 Magisk Root」\
                 （不需要重新打补丁）。"
                    .to_string()
            }
            RootProbeClass::CoreAbsent => {
                "手机里没有检测到 Magisk 核心（magiskd 守护进程没在运行，Magisk App 里 Installed 会显示 N/A，\
                 这时没有「附加设置」可做）。说明补丁 ramdisk 没有生效。\
                 点「继续验证 Magisk Root」会自动冷启动并在必要时从原版重新打补丁；\
                 仍失败请把 magisk-root.log 与 emulator.log 发给支持。"
                    .to_string()
            }
            RootProbeClass::SuDenied => {
                // beta.139: only reached after the automatic Shell
                // grant attempt failed to take effect. The core is
                // proven running (magiskd + magisk -v), so say so —
                // this is not a patch failure and Installed shows
                // the version, not N/A.
                format!(
                    "Magisk 核心已在运行（magiskd 守护进程在，Magisk App 里 Installed 应显示 {}），\
                     但自动给 Shell（uid 2000）授权 su 没有生效，su 仍被拒绝。\
                     请打开 Magisk App → 超级用户，确认 Shell 没有被拒绝（或手动允许 Shell），\
                     然后点「继续验证 Magisk Root」（不需要重新打补丁）；\
                     仍失败请把 magisk-root.log 与 emulator.log 发给支持。",
                    MAGISK_VERSION
                )
            }
            RootProbeClass::WrongVersion(v) => format!(
                "手机里 Magisk 版本是「{}」，不是内置的 {}。请重新点「Magisk Root」用内置版本打补丁。",
                v, MAGISK_VERSION
            ),
            RootProbeClass::DaemonNotReady => {
                "Magisk 守护进程还在启动，稍等片刻自动重试".to_string()
            }
        }
    }
}

fn version_of(output: &str) -> Option<String> {
    let v = output.trim().split(':').next().unwrap_or("").trim();
    // "30.6" / "30.6:MAGISK:R" shape: digits and dots only.
    if !v.is_empty()
        && v.chars().all(|c| c.is_ascii_digit() || c == '.')
        && v.chars().any(|c| c.is_ascii_digit())
    {
        Some(v.to_string())
    } else {
        None
    }
}

/// Classify the four probe outputs. Pure and unit-tested with the
/// exact strings from the user's beta.131 failure.
pub fn classify_root_probes(p: &RootProbes) -> RootProbeClass {
    let su = p.su_magisk.trim();
    let direct = p.magisk_direct.trim();
    let lower_su = su.to_ascii_lowercase();
    let lower_direct = direct.to_ascii_lowercase();

    // Daemon-not-ready signals are the only retryable ones.
    let daemon_waiting = ["daemon", "not ready", "connection refused", "no such file or directory: /dev"]
        .iter()
        .any(|k| lower_su.contains(k) || lower_direct.contains(k))
        && version_of(su).is_none()
        && version_of(direct).is_none();
    // (Checked after the definitive classes below where possible;
    // a version answer always wins.)

    // su works and reports a version.
    if let Some(v) = version_of(su) {
        return if v == MAGISK_VERSION {
            RootProbeClass::Verified
        } else {
            RootProbeClass::WrongVersion(v)
        };
    }

    // Stock toybox su: `su: invalid uid/gid '-c'` — Magisk's su is
    // not installed/active. Core may still be present (additional
    // setup pending) or absent entirely.
    let toybox_su = lower_su.contains("invalid uid/gid");
    // beta.133: daemon evidence ONLY. Direct `magisk -v` prints a
    // compile-time version string even with no daemon; /data/adb
    // permission-denied happens on every unrooted phone; a
    // /system/bin/su symlink proves files, not a running core.
    let daemon_running = magiskd_running(p);
    let core_present = daemon_running;
    if toybox_su {
        return if core_present {
            RootProbeClass::AdditionalSetupPending
        } else {
            RootProbeClass::CoreAbsent
        };
    }

    // su denied by Magisk policy.
    if lower_su.contains("permission denied") || lower_su.contains("not allowed") {
        return if core_present {
            RootProbeClass::SuDenied
        } else {
            RootProbeClass::CoreAbsent
        };
    }

    if daemon_waiting && !daemon_running {
        return RootProbeClass::DaemonNotReady;
    }

    // Daemon running but su silent: additional setup pending.
    // Anything else without a daemon is core absent, whatever
    // files or version strings answered.
    if daemon_running {
        RootProbeClass::AdditionalSetupPending
    } else {
        RootProbeClass::CoreAbsent
    }
}

/// True when `pidof magiskd` answered a numeric pid — the only
/// core-presence evidence that counts (beta.133).
pub fn magiskd_running(p: &RootProbes) -> bool {
    p.pidof_magiskd
        .split_whitespace()
        .any(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
}

/// Android Shell uid — the identity `adb shell` runs as, and the
/// one LaiyuPhone's own su probes / IMEI module flow depend on.
pub const SHELL_UID: u32 = 2000;

/// Guest command that idempotently grants Shell permanent su
/// (beta.139). Magisk 30.6 policy DB (`/data/adb/magisk.db`,
/// written via `magisk --sqlite`): `policies(uid, policy, until,
/// logging, notification)` with policy 2 = allow, 1 = deny,
/// until 0 = permanent; `settings(key, value)` key `root_access`
/// 3 = Apps & ADB (0 disabled / 1 apps only / 2 ADB only), so an
/// apps-only setting cannot keep Shell denied after the grant.
/// REPLACE makes re-runs harmless. Must run as root (adb root on
/// userdebug images); as Shell it is best-effort only.
pub fn shell_su_grant_cmd() -> String {
    format!(
        "magisk --sqlite \"REPLACE INTO policies (uid,policy,until,logging,notification) \
         VALUES({uid},2,0,1,1)\"; \
         magisk --sqlite \"INSERT OR REPLACE INTO settings (key,value) VALUES('root_access',3)\"; \
         magisk --sqlite \"SELECT uid,policy,until FROM policies WHERE uid={uid}\"",
        uid = SHELL_UID
    )
}

/// beta.139: beta.138 proved the core hijack works on the user's
/// phone (magisk -v 30.6:MAGISK:R, magiskd running) yet the flow
/// still reported failure class su_denied because Shell (uid
/// 2000) had never been granted. When the daemon is running and
/// direct `magisk -v` reports the bundled version, root itself
/// has succeeded — an initially-denied su is a missing policy
/// row, not a patch failure, so attempt the automatic grant and
/// re-probe before classifying failure. Never grant when su is
/// already verified, the core is absent, or the version is wrong.
pub fn should_attempt_shell_su_grant(class: &RootProbeClass, p: &RootProbes) -> bool {
    matches!(
        class,
        RootProbeClass::SuDenied | RootProbeClass::AdditionalSetupPending
    ) && magiskd_running(p)
        && version_of(p.magisk_direct.trim()).as_deref() == Some(MAGISK_VERSION)
}

/// Required cpio entries in a correctly patched ramdisk, from
/// Magisk 30.6 boot_patch.sh itself: init replaced by magiskinit,
/// overlay.d/sbin payloads, .backup/.magisk config.
pub const REQUIRED_MANIFEST_ENTRIES: &[&str] = &[
    "init",
    "overlay.d",
    "overlay.d/sbin",
    "overlay.d/sbin/magisk.xz",
    "overlay.d/sbin/stub.xz",
    "overlay.d/sbin/init-ld.xz",
    ".backup",
    ".backup/.magisk",
    // beta.138 hexpatch-fallback trigger (see guest_phase_b_script).
    // Old beta.137 patches lack it, so validate_reusable_patch
    // rejects them and the resume path re-patches automatically.
    "sdcard",
];

/// Parse the MANIFEST_BEGIN..END block out of guest phase B output.
pub fn parse_manifest(output: &str) -> Vec<String> {
    parse_manifest_block(output, "MANIFEST_BEGIN", "MANIFEST_END")
}

/// Parse a named manifest block (beta.135: also the loopback
/// LOOPBACK_MANIFEST_BEGIN..END block from the decompressed
/// gzip output).
pub fn parse_manifest_block(output: &str, begin: &str, end: &str) -> Vec<String> {
    let mut inside = false;
    let mut entries = Vec::new();
    for line in output.lines() {
        let t = line.trim();
        if t == begin { inside = true; continue; }
        if t == end { break; }
        if inside && !t.is_empty() {
            // Skip magiskboot chatter merged via 2>&1
            // ("Loading cpio: [ramdisk.cpio]").
            if t.starts_with("Loading cpio:") { continue; }
            // magiskboot cpio ls may print bare names or
            // "mode size name" rows; keep the last token.
            let name = t.split_whitespace().last().unwrap_or(t)
                .trim_start_matches("./").to_string();
            // Merged top-level + subdir listings repeat the
            // directory rows; dedupe, keep first-seen order.
            if !entries.contains(&name) {
                entries.push(name);
            }
        }
    }
    entries
}

/// Validate a patched-ramdisk manifest + extracted config + init
/// size against the bundled magiskinit. Loud, specific failure.
pub fn validate_patch_manifest(
    manifest: &[String],
    magisk_config: &str,
    patched_init_size: Option<u64>,
    magiskinit_size: Option<u64>,
    cpio_status: Option<i32>,
) -> Result<(), String> {
    let missing: Vec<&str> = REQUIRED_MANIFEST_ENTRIES.iter()
        .filter(|e| !manifest.iter().any(|m| m == *e))
        .cloned().collect();
    if !missing.is_empty() {
        // Honest readings (beta.134): beta.133 reported a
        // validation blind spot as "补丁不完整" while cpio test,
        // config and init size all proved the patch complete.
        // Carry those readings so the next failure is diagnosable
        // from the dialog alone.
        return Err(format!(
            "补丁 ramdisk 内容校验失败：cpio 清单缺少 {}（清单共 {} 项）；判读：PATCHED_CPIO_STATUS={}，.backup/.magisk 配置{}，init 大小 {:?} / magiskinit 大小 {:?}。已中止，未启用 Root",
            missing.join("、"), manifest.len(),
            cpio_status.map(|s| s.to_string()).unwrap_or_else(|| "未知".into()),
            if magisk_config.contains("KEEPVERITY=true") { "已读到" } else { "未读到" },
            patched_init_size, magiskinit_size
        ));
    }
    // beta.135: config aligned to official avd_patch 3 lines
    // (KEEPVERITY / KEEPFORCEENCRYPT / PREINITDEVICE).
    // boot_patch.sh's extra RECOVERYMODE / VENDORBOOT / SHA1
    // lines must have been filtered out in phase B.
    for flag in ["KEEPVERITY=true", "KEEPFORCEENCRYPT=true"] {
        if !magisk_config.lines().any(|l| l.trim() == flag) {
            return Err(format!(
                "补丁 ramdisk 内容校验失败：.backup/.magisk 配置缺少 {}（实际：{}），已中止，未启用 Root",
                flag, magisk_config.trim().replace('\n', "; ")
            ));
        }
    }
    for extra in ["RECOVERYMODE=", "VENDORBOOT=", "SHA1="] {
        if magisk_config.lines().any(|l| l.trim().starts_with(extra)) {
            return Err(format!(
                "补丁 ramdisk 内容校验失败：.backup/.magisk 配置仍含非官方 AVD 行 {}（实际：{}），配置对齐未生效，已中止，未启用 Root",
                extra, magisk_config.trim().replace('\n', "; ")
            ));
        }
    }
    match (patched_init_size, magiskinit_size) {
        (Some(a), Some(b)) if a == b && a > 0 => Ok(()),
        (a, b) => Err(format!(
            "补丁 ramdisk 内容校验失败：cpio 里的 init 大小 {:?} 与内置 magiskinit 大小 {:?} 不一致，init 没有被正确替换，已中止，未启用 Root",
            a, b
        )),
    }
}

/// Provenance sidecar for a patched ramdisk (beta.133).
#[derive(Debug, Clone, PartialEq)]
pub struct PatchProvenance {
    pub magisk_version: String,
    pub stock_sha256: String,
    pub patched_sha256: String,
    pub patched_size: u64,
    pub cpio_status: i32,
    pub created_at: String,
    /// Output compression (beta.135). Empty for beta.134-and-
    /// earlier sidecars, which recorded no format — those files
    /// are lz4_legacy and must be re-patched as gzip.
    pub format: String,
    pub manifest: Vec<String>,
}

impl PatchProvenance {
    pub fn to_text(&self) -> String {
        format!(
            "magisk_version={}\nstock_sha256={}\npatched_sha256={}\npatched_size={}\ncpio_status={}\ncreated_at={}\nformat={}\nmanifest={}\n",
            self.magisk_version, self.stock_sha256, self.patched_sha256,
            self.patched_size, self.cpio_status, self.created_at,
            self.format, self.manifest.join(",")
        )
    }
    pub fn from_text(text: &str) -> Option<PatchProvenance> {
        let get = |k: &str| text.lines().find_map(|l| l.trim().strip_prefix(k).map(|v| v.trim().to_string()));
        Some(PatchProvenance {
            magisk_version: get("magisk_version=")?,
            stock_sha256: get("stock_sha256=")?,
            patched_sha256: get("patched_sha256=")?,
            patched_size: get("patched_size=")?.parse().ok()?,
            cpio_status: get("cpio_status=")?.parse().ok()?,
            created_at: get("created_at=")?,
            format: get("format=").unwrap_or_default(),
            manifest: get("manifest=")?.split(',').filter(|x| !x.is_empty()).map(|x| x.to_string()).collect(),
        })
    }
    /// Human origin line for summaries.
    pub fn describe(&self) -> String {
        format!("Magisk {} 于 {} 打补丁（{} 输出，原版 SHA-256 {}）",
            self.magisk_version, self.created_at,
            if self.format.is_empty() { "旧格式" } else { &self.format },
            self.stock_sha256)
    }
}

/// Decide whether an existing patched ramdisk may be reused:
/// sidecar must exist, parse, match the bundled Magisk version,
/// match the file's current size+SHA, and carry a complete
/// manifest. Anything else (incl. beta.131/132 files with no
/// sidecar) is unknown provenance -> re-patch. Err says why.
pub fn validate_reusable_patch(
    patched: &Path,
    meta: &Path,
) -> Result<PatchProvenance, String> {
    let text = std::fs::read_to_string(meta).map_err(|_| {
        "补丁文件没有出处记录（旧版本生成的），来源不明".to_string()
    })?;
    let prov = PatchProvenance::from_text(&text)
        .ok_or_else(|| "补丁文件出处记录损坏".to_string())?;
    if prov.magisk_version != MAGISK_VERSION {
        return Err(format!("补丁文件是 Magisk {} 打的，不是内置的 {}", prov.magisk_version, MAGISK_VERSION));
    }
    if prov.format != PATCHED_RAMDISK_FORMAT {
        return Err(format!(
            "补丁文件是旧格式输出（{}），beta.135 起补丁 ramdisk 固定 {} 输出，需要自动重新打补丁",
            if prov.format.is_empty() { "未记录格式，beta.134 的 lz4_legacy" } else { &prov.format },
            PATCHED_RAMDISK_FORMAT
        ));
    }
    let size = std::fs::metadata(patched).map(|m| m.len())
        .map_err(|e| format!("补丁文件不可读：{}", e))?;
    if size != prov.patched_size {
        return Err(format!("补丁文件大小 {} 与出处记录 {} 不一致", size, prov.patched_size));
    }
    let sha = file_sha256_hex(patched)?;
    if sha != prov.patched_sha256 {
        return Err("补丁文件 SHA-256 与出处记录不一致".to_string());
    }
    let missing: Vec<&str> = REQUIRED_MANIFEST_ENTRIES.iter()
        .filter(|e| !prov.manifest.iter().any(|m| m == *e)).cloned().collect();
    if !missing.is_empty() {
        return Err(format!("补丁文件清单不完整（缺少 {}）", missing.join("、")));
    }
    Ok(prov)
}


// ── Boot evidence (beta.135) ──
//
// Beta.134 cold-started a complete patched ramdisk with
// `-ramdisk` verifiably passed, no snapshot, boot_completed —
// and still core_absent. Two indistinguishable causes remained:
// the emulator silently bypassed the patched ramdisk (fallback
// to the shared stock image), or magiskinit ran and fail-safe
// handed back to stock init. Beta.135 collects boot evidence
// after every core-absent cold start so the dialog/log verdict
// distinguishes them instead of guessing.

/// Raw boot-evidence probe outputs after a cold start.
#[derive(Debug, Clone, Default)]
pub struct BootEvidence {
    /// `getprop ro.boot.qemu.avd_name` — probed-phone identity.
    pub avd_name: String,
    /// `cat /proc/cmdline`.
    pub cmdline: String,
    /// `ls -la /`.
    pub root_ls: String,
    /// `ls -la /debug_ramdisk`.
    pub debug_ramdisk_ls: String,
    /// `ls -la /sbin`.
    pub sbin_ls: String,
    /// `logcat -d | grep -iE 'magisk|init-ld' | head -n 50`.
    pub logcat_magisk: String,
    /// `getprop ro.build.type` (userdebug = adb root possible).
    pub build_type: String,
    /// `getprop ro.crypto.state`.
    pub crypto_state: String,
    /// beta.137 deeper evidence.
    pub debuggable: String,
    pub block_by_name: String,
    pub mount_data: String,
    pub logcat_init: String,
    pub getenforce: String,
    /// beta.138: `ls -la /sdcard` (system-root symlink whose
    /// absence broke the SwitchRoot hijack) and
    /// `grep -E 'magisk|debug_ramdisk' /proc/mounts`.
    pub sdcard_ls: String,
    pub proc_mounts_magisk: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BootEvidenceVerdict {
    /// No magisk traces anywhere and no overlay.d/.backup in
    /// the booted rootfs: the patched ramdisk was bypassed
    /// (emulator fell back to the shared stock ramdisk).
    RamdiskBypassed,
    /// logcat carries magiskinit/init-ld lines: the patched
    /// ramdisk WAS used, magiskinit ran and abandoned takeover.
    MagiskinitAbandoned,
    /// overlay.d/.backup present in the booted rootfs but no
    /// logcat traces: ramdisk adopted, magiskinit silent.
    RamdiskAdoptedInconclusive,
}

impl BootEvidence {
    pub fn verdict(&self) -> BootEvidenceVerdict {
        let logcat = self.logcat_magisk.to_ascii_lowercase();
        if logcat.contains("magisk") || logcat.contains("init-ld") {
            return BootEvidenceVerdict::MagiskinitAbandoned;
        }
        let adopted = [&self.root_ls, &self.debug_ramdisk_ls, &self.sbin_ls]
            .iter()
            .any(|ls| ls.contains("overlay.d") || ls.contains(".backup"));
        if adopted {
            BootEvidenceVerdict::RamdiskAdoptedInconclusive
        } else {
            BootEvidenceVerdict::RamdiskBypassed
        }
    }
    /// EnvFix (adb root environment build) is meaningful when
    /// the patched ramdisk was adopted. beta.136 evidence: the
    /// user's google_apis image reports ro.build.type=user (not
    /// userdebug), so the old userdebug gate silently skipped
    /// EnvFix; whether adb root works is decided by trying it
    /// (Play Store images refuse, google_apis allows).
    /// beta.167: also apply when the ramdisk was adopted but
    /// logcat is silent (RamdiskAdoptedInconclusive) — on a
    /// slower API 34 boot the magiskinit log lines can rotate
    /// out of the logcat buffer before evidence collection, and
    /// building /data/adb/magisk is idempotent; only a truly
    /// bypassed ramdisk (no traces at all) skips EnvFix.
    pub fn envfix_applicable(&self) -> bool {
        matches!(
            self.verdict(),
            BootEvidenceVerdict::MagiskinitAbandoned
                | BootEvidenceVerdict::RamdiskAdoptedInconclusive
        )
    }
    /// One verdict line for the summary block / dialog.
    pub fn summary_line(&self) -> String {
        let verdict = match self.verdict() {
            BootEvidenceVerdict::RamdiskBypassed =>
                "补丁 ramdisk 被绕过（开机后无任何 Magisk 痕迹、根目录无 overlay.d/.backup，模拟器疑似回退共享原版 ramdisk）",
            BootEvidenceVerdict::MagiskinitAbandoned =>
                "magiskinit 已运行但放弃接管（logcat 有 Magisk 痕迹，补丁 ramdisk 确实被采用）",
            BootEvidenceVerdict::RamdiskAdoptedInconclusive =>
                "补丁 ramdisk 已被采用（根目录有 overlay.d/.backup）但 logcat 无 Magisk 痕迹，接管失败原因未明",
        };
        let second_stage = if self.logcat_magisk.to_ascii_lowercase().contains("second stage")
            || self.logcat_init.to_ascii_lowercase().contains("second stage") {
            "已进入第二阶段"
        } else {
            "未进入第二阶段"
        };
        format!(
            "开机证据判读：{}（{}）；AVD={}，ro.build.type={}，ro.debuggable={}，ro.crypto.state={}，getenforce={}（完整探针输出见 magisk-root.log）",
            verdict,
            second_stage,
            self.avd_name.trim(),
            self.build_type.trim(),
            self.debuggable.trim(),
            self.crypto_state.trim(),
            self.getenforce.trim()
        )
    }
}

/// Summary block appended at the end of magisk-root.log and shown
/// at the top of the result dialog. Honest (beta.133): states
/// whether THIS run cold-started, whether the patch is fresh or
/// reused with provenance, and carries raw probe outputs. No
/// bare path line implying the patch is active.
pub fn root_summary_block(
    patch_origin: &str,
    cold_started: bool,
    cpio_status: Option<i32>,
    patched_size: Option<u64>,
    patched_sha256: Option<&str>,
    ramdisk_path: &std::path::Path,
    class: &RootProbeClass,
    probes: Option<&RootProbes>,
    evidence: Option<&BootEvidence>,
) -> String {
    let probe_text = match probes {
        Some(p) => format!(
            "\n探针原始输出：\n  magisk -v: {}\n  su -c 'magisk -v': {}\n  pidof magiskd: {}\n  ls -l /system/bin/su: {}",
            p.magisk_direct.trim(), p.su_magisk.trim(),
            p.pidof_magiskd.trim(), p.ls_su.trim()
        ),
        None => String::new(),
    };
    let evidence_text = match evidence {
        Some(e) => format!("\n{}", e.summary_line()),
        None => String::new(),
    };
    format!(
        "── Magisk Root 摘要 ──\n\
         补丁来源：{}\n\
         本次运行：{}\n\
         补丁文件：{}（{} 字节，SHA-256 {}，cpio 状态 {}）\n\
         验证分类：{}（{}）\n\
         {}{}{}",
        patch_origin,
        if cold_started {
            "已冷启动（带补丁 ramdisk）后探针"
        } else {
            "未冷启动（仅对当前运行状态探针）"
        },
        ramdisk_path.display(),
        patched_size.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        patched_sha256.unwrap_or("?"),
        cpio_status.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        class.code(),
        class.summary(),
        if class.retryable() { "可自动重试" } else { "不自动重试（按上面说明处理）" },
        probe_text,
        evidence_text
    )
}

// ── Logged, timed-out command runner ──

pub struct Captured {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub fn log_line(log_path: &Path, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(f, "{}", line);
    }
}

pub fn log_tail(log_path: &Path, max_lines: usize) -> String {
    let content = std::fs::read_to_string(log_path).unwrap_or_default();
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// Run one external command with the root-flow environment, a hard
/// timeout, and full stdout/stderr appended to the log file. No
/// invisible prompts: stdin is closed.
pub fn run_logged(
    program: &Path,
    args: &[String],
    sdk_path: &Path,
    timeout: Duration,
    log_path: &Path,
) -> Result<Captured, String> {
    log_line(log_path, &format!("$ {} {}", program.display(), args.join(" ")));
    let tmp = std::env::temp_dir().join(format!(
        "laiyu-root-cmd-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let out_file = std::fs::File::create(tmp.with_extension("out"))
        .map_err(|e| format!("创建临时输出文件失败：{}", e))?;
    let err_file = std::fs::File::create(tmp.with_extension("err"))
        .map_err(|e| format!("创建临时输出文件失败：{}", e))?;
    let mut cmd = sdk::new_command(program);
    cmd.args(args)
        .envs(build_env(sdk_path))
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file));
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动命令失败 {}：{}", program.display(), e))?;
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(format!("等待命令失败：{}", e)),
        }
    };
    let stdout = std::fs::read_to_string(tmp.with_extension("out")).unwrap_or_default();
    let stderr = std::fs::read_to_string(tmp.with_extension("err")).unwrap_or_default();
    let _ = std::fs::remove_file(tmp.with_extension("out"));
    let _ = std::fs::remove_file(tmp.with_extension("err"));
    if !stdout.trim().is_empty() {
        log_line(log_path, stdout.trim_end());
    }
    if !stderr.trim().is_empty() {
        log_line(log_path, &format!("[stderr] {}", stderr.trim_end()));
    }
    match status {
        Some(status) => {
            log_line(log_path, &format!("[exit {:?}]", status.code()));
            Ok(Captured {
                success: status.success(),
                code: status.code(),
                stdout,
                stderr,
            })
        }
        None => {
            log_line(log_path, &format!("[timeout after {:?}]", timeout));
            Err(format!(
                "命令超时（{} 秒）已终止：{} {}",
                timeout.as_secs(),
                program.display(),
                args.join(" ")
            ))
        }
    }
}

/// adb pinned to `serial`, logged + timed out. Err carries the
/// command output so callers can show it.
pub fn adb(
    sdk_path: &Path,
    serial: &str,
    rest: &[&str],
    timeout: Duration,
    log_path: &Path,
) -> Result<Captured, String> {
    let adb = sdk::get_adb_path(&sdk_path.to_path_buf());
    run_logged(&adb, &adb_args(serial, rest), sdk_path, timeout, log_path)
}

pub fn adb_ok(
    sdk_path: &Path,
    serial: &str,
    rest: &[&str],
    timeout: Duration,
    log_path: &Path,
    what: &str,
) -> Result<Captured, String> {
    let out = adb(sdk_path, serial, rest, timeout, log_path)?;
    if out.success {
        Ok(out)
    } else {
        Err(format!(
            "{}失败（exit {:?}）：{}{}",
            what,
            out.code,
            out.stdout.trim(),
            if out.stderr.trim().is_empty() {
                String::new()
            } else {
                format!(" {}", out.stderr.trim())
            }
        ))
    }
}

// ── Bundled asset ──

/// Locate the bundled Magisk 30.6 APK (exe-dir layout first — that
/// is how Laiyu packaging stages it — then bundle resources, then
/// the dev tree).
pub fn bundled_magisk_apk() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .unwrap_or_default()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let mut candidates: Vec<PathBuf> = vec![
        exe_dir.join("magisk").join(MAGISK_ASSET_NAME),
        exe_dir.join(MAGISK_ASSET_NAME),
        PathBuf::from("../src-tauri/magisk").join(MAGISK_ASSET_NAME),
        PathBuf::from("src-tauri/magisk").join(MAGISK_ASSET_NAME),
    ];
    if let Some(rd) = paths::resource_dir() {
        candidates.push(rd.join("magisk").join(MAGISK_ASSET_NAME));
        candidates.push(rd.join(MAGISK_ASSET_NAME));
    }
    candidates.into_iter().find(|p| p.exists())
}

/// Verify the asset exists, matches the pinned official SHA-256,
/// and self-reports version 30.6. Returns the extracted
/// util_functions.sh text for reuse.
pub fn verify_magisk_asset(apk: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(apk)
        .map_err(|e| format!("内置 Magisk 资产不可读 {}：{}", apk.display(), e))?;
    if meta.len() != MAGISK_ASSET_SIZE {
        return Err(format!(
            "内置 Magisk 资产大小不对（{} 字节，应为 {}），打包资源可能损坏，已中止",
            meta.len(),
            MAGISK_ASSET_SIZE
        ));
    }
    let sha = file_sha256_hex(apk)?;
    if sha != MAGISK_ASSET_SHA256 {
        return Err(format!(
            "内置 Magisk 资产 SHA-256 校验失败（{}），与官方 v{} 发布资产不一致，已中止",
            sha, MAGISK_VERSION
        ));
    }
    let util = read_apk_entry(apk, "assets/util_functions.sh")?;
    let util_text = String::from_utf8_lossy(&util).to_string();
    match parse_magisk_ver(&util_text).as_deref() {
        Some(v) if v == MAGISK_VERSION => Ok(util_text),
        other => Err(format!(
            "内置 Magisk 资产自报版本 {:?}，不是 {}，已中止",
            other, MAGISK_VERSION
        )),
    }
}

fn read_apk_entry(apk: &Path, entry: &str) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(apk)
        .map_err(|e| format!("打开 Magisk 资产失败：{}", e))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| format!("Magisk 资产不是有效的 APK/ZIP：{}", e))?;
    let mut f = zip
        .by_name(entry)
        .map_err(|e| format!("Magisk 资产缺少 {}：{}", entry, e))?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut f, &mut buf)
        .map_err(|e| format!("读取 {} 失败：{}", entry, e))?;
    Ok(buf)
}

/// Extract the official patch assets for `guest_abi` into `dir`,
/// renamed to the names boot_patch.sh expects. Returns file names.
pub fn extract_patch_assets(apk: &Path, guest_abi: &str, dir: &Path) -> Result<Vec<String>, String> {
    let lib = apk_lib_dir(guest_abi).ok_or_else(|| {
        format!("不支持的手机 CPU 架构「{}」，无法选择 Magisk 二进制", guest_abi)
    })?;
    let entries: Vec<(String, &str)> = vec![
        ("assets/boot_patch.sh".into(), "boot_patch.sh"),
        ("assets/util_functions.sh".into(), "util_functions.sh"),
        ("assets/addon.d.sh".into(), "addon.d.sh"),
        ("assets/app_functions.sh".into(), "app_functions.sh"),
        ("assets/stub.apk".into(), "stub.apk"),
        (format!("{}/libmagisk.so", lib), "magisk"),
        (format!("{}/libmagiskinit.so", lib), "magiskinit"),
        (format!("{}/libmagiskboot.so", lib), "magiskboot"),
        (format!("{}/libinit-ld.so", lib), "init-ld"),
        (format!("{}/libbusybox.so", lib), "busybox"),
    ];
    std::fs::create_dir_all(dir).map_err(|e| format!("创建临时目录失败：{}", e))?;
    let mut names = Vec::new();
    for (entry, name) in entries {
        let data = read_apk_entry(apk, &entry)?;
        if data.is_empty() {
            return Err(format!("Magisk 资产 {} 为空，已中止", entry));
        }
        std::fs::write(dir.join(name), &data)
            .map_err(|e| format!("写出 {} 失败：{}", name, e))?;
        names.push(name.to_string());
    }
    Ok(names)
}

// ── Stock ramdisk location ──

pub struct StockRamdisk {
    /// File actually used as the patch source (read-only).
    pub source: PathBuf,
    /// The shared system image's ramdisk.img (never modified).
    pub shared: PathBuf,
    /// `ramdisk.img.backup` next to it: evidence the shared image
    /// was patched in place by the old rootAVD flow.
    pub backup: Option<PathBuf>,
}

/// Resolve the stock ramdisk from the AVD config.ini
/// `image.sysdir.1`, as an absolute path under the configured SDK.
pub fn stock_ramdisk(sdk_path: &Path, avd_dir: &Path) -> Result<StockRamdisk, String> {
    let config_ini = avd_dir.join("config.ini");
    let ini = std::fs::read_to_string(&config_ini)
        .map_err(|e| format!("读取 {} 失败：{}", config_ini.display(), e))?;
    let sysdir = ini
        .lines()
        .find_map(|l| {
            let t = l.trim();
            let rest = t.strip_prefix("image.sysdir.1")?;
            let rest = rest.trim_start().strip_prefix('=')?;
            Some(rest.trim().to_string())
        })
        .ok_or_else(|| format!("{} 里没有 image.sysdir.1，无法定位系统镜像", config_ini.display()))?;
    let sysdir_path = PathBuf::from(&sysdir);
    let image_dir = if sysdir_path.is_absolute() {
        sysdir_path
    } else {
        sdk_path.join(sysdir_path)
    };
    let shared = image_dir.join("ramdisk.img");
    if !shared.exists() {
        return Err(format!(
            "系统镜像的 ramdisk.img 不存在：{}（SDK 路径是否正确？当前配置 {}）",
            shared.display(),
            sdk_path.display()
        ));
    }
    let backup_path = image_dir.join("ramdisk.img.backup");
    let backup = if backup_path.exists() {
        Some(backup_path)
    } else {
        None
    };
    // If the old flow patched the shared image in place, its
    // .backup is the stock copy — patch from that (read-only) and
    // tell the user; never delete or overwrite either file.
    let source = backup.clone().unwrap_or_else(|| shared.clone());
    Ok(StockRamdisk { source, shared, backup })
}

pub fn shared_image_warning(stock: &StockRamdisk) -> Option<String> {
    stock.backup.as_ref().map(|backup| {
        format!(
            "检测到共享系统镜像旁有旧版 rootAVD 留下的备份 {}，说明共享的 {} 可能已被旧版就地改过。\
             本次补丁改用该备份（原版）作为来源，两个文件都不会被修改或删除。\
             如需把共享镜像恢复原版，请手动把 ramdisk.img.backup 复制覆盖 ramdisk.img\
             （恢复后用 Android Studio 启动的手机也不再带旧 Root）；不恢复也不影响本次每台手机独立的 Root。",
            backup.display(),
            stock.shared.display()
        )
    })
}


// ── beta.137: concatenated cpio archives + env pre-seed ──
//
// Android 11+ emulator ramdisk.img often concatenates TWO cpio
// archives (generic + vendor) inside one compressed stream; the
// kernel unpacks them sequentially, later entries winning.
// Magisk's boot_patch.sh assumes the cpio it is fed is the whole
// logical ramdisk. beta.136 evidence: PATCH_OK, cold start,
// logcat only `magiskinit: First Stage Init`, no second stage,
// /debug_ramdisk empty — magiskinit's fragile SwitchRoot hijack
// silently failed (its steps are log-only on error), consistent
// with the vendor archive (first_stage_ramdisk/fstab.ranchu
// etc.) being truncated at the first TRAILER!!! by the
// decompress/fake-boot path. avdroot (MIT) and rootAVD both
// merge the archives before patching; this is an independent
// implementation of that idea on the host.

/// Decode an LZ4 legacy stream (magic 02 21 4c 18, then
/// u32le block-size + block pairs; concatenated streams repeat
/// the magic). Blocks are raw LZ4 block format.
pub fn lz4_legacy_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        if data.len() - pos < 4 || &data[pos..pos + 4] != [0x02, 0x21, 0x4c, 0x18] {
            // Tolerate zero padding between concatenated streams.
            if data[pos..].iter().all(|&b| b == 0) { break; }
            return Err(format!("lz4_legacy: bad magic at {}", pos));
        }
        pos += 4;
        loop {
            if pos >= data.len() { break; }
            if pos + 4 > data.len() { return Err("lz4_legacy: truncated block size".into()); }
            let size = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            if size == 0 { break; }
            if pos + size > data.len() { return Err("lz4_legacy: truncated block".into()); }
            lz4_block_decompress(&data[pos..pos + size], &mut out)?;
            pos += size;
            // Next concatenated stream?
            if pos + 4 <= data.len() && &data[pos..pos + 4] == [0x02, 0x21, 0x4c, 0x18] { break; }
        }
    }
    if out.is_empty() { return Err("lz4_legacy: empty output".into()); }
    Ok(out)
}

fn lz4_block_decompress(block: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
    let mut i = 0usize;
    while i < block.len() {
        let token = block[i]; i += 1;
        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if i >= block.len() { return Err("lz4: truncated literal length".into()); }
                let b = block[i]; i += 1; lit_len += b as usize;
                if b != 255 { break; }
            }
        }
        if i + lit_len > block.len() { return Err("lz4: truncated literals".into()); }
        out.extend_from_slice(&block[i..i + lit_len]);
        i += lit_len;
        if i >= block.len() { break; }
        if i + 2 > block.len() { return Err("lz4: truncated offset".into()); }
        let offset = u16::from_le_bytes(block[i..i + 2].try_into().unwrap()) as usize;
        i += 2;
        if offset == 0 || offset > out.len() { return Err("lz4: bad offset".into()); }
        let mut match_len = (token & 0x0f) as usize;
        if match_len == 15 {
            loop {
                if i >= block.len() { return Err("lz4: truncated match length".into()); }
                let b = block[i]; i += 1; match_len += b as usize;
                if b != 255 { break; }
            }
        }
        match_len += 4;
        let start = out.len() - offset;
        for k in 0..match_len {
            let b = out[start + k];
            out.push(b);
        }
    }
    Ok(())
}

pub struct MergedCpio {
    pub bytes: Vec<u8>,
    pub archives: usize,
    pub entries: usize,
    pub has_fstab_ranchu: bool,
}

/// Merge concatenated newc cpio archives into one: drop every
/// TRAILER!!! entry, later entries win on name collisions
/// (kernel sequential-unpack semantics), append one trailer.
pub fn merge_cpio_archives(data: &[u8]) -> Result<MergedCpio, String> {
    let hex = |b: &[u8]| -> Result<usize, String> {
        std::str::from_utf8(b).ok()
            .and_then(|s| usize::from_str_radix(s, 16).ok())
            .ok_or_else(|| "cpio: bad hex field".to_string())
    };
    let mut order: Vec<String> = Vec::new();
    let mut by_name: std::collections::HashMap<String, (usize, usize)> = std::collections::HashMap::new();
    let mut archives = 0usize;
    let mut pos = 0usize;
    while pos < data.len() {
        // Skip zero padding between archives.
        while pos < data.len() && data[pos] == 0 { pos += 1; }
        if pos >= data.len() { break; }
        if pos + 110 > data.len() { return Err(format!("cpio: truncated header at {}", pos)); }
        let hdr = &data[pos..pos + 110];
        if &hdr[0..6] != b"070701" && &hdr[0..6] != b"070702" {
            return Err(format!("cpio: bad magic at {}", pos));
        }
        let filesize = hex(&hdr[54..62])?;
        let namesize = hex(&hdr[94..102])?;
        if namesize == 0 { return Err("cpio: zero namesize".into()); }
        let name_start = pos + 110;
        let name_end = name_start + namesize - 1;
        if name_end > data.len() { return Err("cpio: truncated name".into()); }
        let name = String::from_utf8_lossy(&data[name_start..name_end]).to_string();
        let data_start = (name_start + namesize + 3) & !3;
        let data_end = data_start + filesize;
        if data_end > data.len() { return Err("cpio: truncated data".into()); }
        let next = (data_end + 3) & !3;
        if name == "TRAILER!!!" {
            archives += 1;
        } else {
            if !by_name.contains_key(&name) { order.push(name.clone()); }
            by_name.insert(name, (pos, next.min(data.len())));
        }
        pos = next;
    }
    if archives == 0 { return Err("cpio: no TRAILER!!! found".into()); }
    if order.is_empty() { return Err("cpio: no entries".into()); }
    let mut out = Vec::new();
    for name in &order {
        let (a, b) = by_name[name];
        out.extend_from_slice(&data[a..b]);
        while out.len() % 4 != 0 { out.push(0); }
    }
    // Final trailer (newc, namesize 11 incl NUL).
    let mut trailer = Vec::new();
    trailer.extend_from_slice(b"070701");
    for (i, v) in [0u32, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 11, 0].iter().enumerate() {
        let _ = i;
        trailer.extend_from_slice(format!("{:08x}", v).as_bytes());
    }
    trailer.extend_from_slice(b"TRAILER!!!\0");
    while trailer.len() % 4 != 0 { trailer.push(0); }
    out.extend_from_slice(&trailer);
    while out.len() % 512 != 0 { out.push(0); }
    Ok(MergedCpio {
        has_fstab_ranchu: order.iter().any(|n| n.ends_with("fstab.ranchu")),
        entries: order.len(),
        archives,
        bytes: out,
    })
}

/// Host-side stock ramdisk preparation: decompress (lz4_legacy /
/// gzip / raw) and merge concatenated cpio archives. Returns
/// None for formats handled by the guest fallback (xz).
pub fn prepare_stock_cpio(bytes: &[u8], compression: Option<&str>) -> Option<Result<MergedCpio, String>> {
    use std::io::Read;
    let raw: Result<Vec<u8>, String> = match compression {
        Some("lz4_legacy") => lz4_legacy_decompress(bytes),
        Some("gzip") => {
            let mut v = Vec::new();
            flate2::read::MultiGzDecoder::new(bytes)
                .read_to_end(&mut v)
                .map(|_| v)
                .map_err(|e| format!("gzip 解压失败：{}", e))
        }
        None => Ok(bytes.to_vec()),
        Some(_) => return None,
    };
    Some(raw.and_then(|r| merge_cpio_archives(&r)))
}

/// Guest command building the complete /data/adb/magisk
/// environment from this run's patch assets (beta.138: stub.apk
/// no longer pre-seeded and any old copy removed — beta.137
/// evidence showed the Magisk App base.apk corrupted (EOCD not
/// found), stub/full-package conflict; beta.137: run
/// BEFORE the cold start with the patched ramdisk — magiskd
/// decides env completeness once at startup; also reused by
/// EnvFix after a core-absent cold start).
pub fn env_build_cmd(guest_dir: &str) -> String {
    format!(
        "mkdir -p /data/adb/magisk && rm -f /data/adb/magisk/stub.apk && \
         cp {g}/magisk {g}/magiskinit {g}/magiskboot {g}/busybox \
            {g}/util_functions.sh {g}/boot_patch.sh \
            {g}/addon.d.sh {g}/app_functions.sh \
            /data/adb/magisk/ && \
         chmod 755 /data/adb/magisk/magisk /data/adb/magisk/magiskinit \
            /data/adb/magisk/magiskboot /data/adb/magisk/busybox \
            /data/adb/magisk/*.sh && \
         ls -la /data/adb/magisk",
        g = guest_dir
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn env_uses_configured_sdk_and_platform_tools_path() {
        let sdk = PathBuf::from("/opt/custom-sdk");
        let env = build_env(&sdk);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap();
        assert_eq!(get("ANDROID_HOME"), "/opt/custom-sdk");
        assert_eq!(get("ANDROID_SDK_ROOT"), "/opt/custom-sdk");
        assert!(get("PATH").starts_with("/opt/custom-sdk/platform-tools"));
        assert!(get("PATH").contains("/opt/custom-sdk/emulator"));
    }

    #[test]
    fn adb_args_always_pin_serial() {
        assert_eq!(
            adb_args("emulator-5554", &["shell", "id"]),
            vec!["-s", "emulator-5554", "shell", "id"]
        );
    }

    #[test]
    fn compression_detection() {
        assert_eq!(ramdisk_compression(&[0x02, 0x21, 0x4c, 0x18, 0]).unwrap(), Some("lz4_legacy"));
        assert_eq!(ramdisk_compression(&[0x1f, 0x8b, 0x08]).unwrap(), Some("gzip"));
        assert_eq!(ramdisk_compression(b"070701rest").unwrap(), None);
        assert!(ramdisk_compression(&[0xde, 0xad]).is_err());
    }

    #[test]
    fn fake_boot_header_layout() {
        let hdr = fake_boot_header(0x12345678);
        assert_eq!(&hdr[0..8], b"ANDROID!");
        assert_eq!(&hdr[8..16], &[0u8; 8]); // kernel size/addr
        assert_eq!(&hdr[16..20], &0x12345678u32.to_le_bytes());
        assert_eq!(&hdr[20..36], &[0u8; 16]);
        assert_eq!(&hdr[36..40], &2048u32.to_le_bytes());
    }

    #[test]
    fn parse_magisk_ver_from_util_functions() {
        assert_eq!(
            parse_magisk_ver("MAGISK_VER='30.6'\nMAGISK_VER_CODE=30600\n").as_deref(),
            Some("30.6")
        );
        assert_eq!(parse_magisk_ver("nothing"), None);
    }

    #[test]
    fn success判定_requires_changed_hash_and_version() {
        // Happy path.
        assert_eq!(
            verify_root_success("aaa", Some("bbb"), Some("30.6:MAGISK:R")).unwrap(),
            "30.6"
        );
        // No patched file.
        assert!(verify_root_success("aaa", None, Some("30.6")).is_err());
        // Unchanged hash (the old silent-failure mode).
        let e = verify_root_success("aaa", Some("aaa"), Some("30.6")).unwrap_err();
        assert!(e.contains("哈希未变"), "{}", e);
        // No version back from su.
        assert!(verify_root_success("aaa", Some("bbb"), None).is_err());
        assert!(verify_root_success("aaa", Some("bbb"), Some("")).is_err());
        assert!(verify_root_success("aaa", Some("bbb"), Some("su: not found")).is_err());
        // Wrong (old) version still resident.
        assert!(verify_root_success("aaa", Some("bbb"), Some("26.4:MAGISK:R")).is_err());
    }

    #[test]
    fn guest_scripts_run_official_boot_patch_on_fake_boot() {
        let a = guest_phase_a_script(Some("lz4_legacy"), &guest_patch_dir("123-4"));
        assert!(a.contains("magiskboot decompress stock-ramdisk.img ramdisk.cpio"));
        assert!(a.contains("CPIO_STATUS="));
        let b = guest_phase_b_script(&guest_patch_dir("123-4"));
        assert!(b.contains("magiskboot repack fakebootheader.img fakeboot.img"));
        assert!(b.contains("busybox sh boot_patch.sh fakeboot.img"));
        // beta.135: output always gzip, never the stock method
        // (beta.134 lz4_legacy cold-started core-absent).
        assert!(b.contains("magiskboot compress=gzip ramdisk.cpio patched-ramdisk.img"));
        assert!(!b.contains("compress=lz4_legacy"));
        assert!(b.contains("OUTPUT_FORMAT=gzip"));
        // Config aligned to official avd_patch 3 lines.
        assert!(b.contains("grep -E '^(KEEPVERITY|KEEPFORCEENCRYPT|PREINITDEVICE)='"));
        // Extracted config is mode 000; non-root guest/CI must chmod.
        assert!(b.contains("chmod 644 config.orig"));
        assert!(b.contains("\"add 000 .backup/.magisk config3\""));
        // Loopback decompress verification of the gzip output.
        assert!(b.contains("magiskboot decompress patched-ramdisk.img loopback.cpio"));
        assert!(b.contains("LOOPBACK_CPIO_STATUS="));
        assert!(b.contains("LOOPBACK_MANIFEST_BEGIN"));
        assert!(b.contains("PATCH_OK"));
        assert!(b.contains("magiskboot cpio ramdisk.cpio ls"));
        // Recursive manifest (beta.134): top-level ls alone is
        // non-recursive and false-killed complete patches.
        assert!(b.contains("\"ls overlay.d\""));
        assert!(b.contains("\"ls overlay.d/sbin\""));
        assert!(b.contains("\"ls .backup\""));
        assert!(b.contains("MANIFEST_BEGIN"));
        assert!(b.contains("KEEPVERITY=true KEEPFORCEENCRYPT=true RECOVERYMODE=false"));
        // beta.138: empty sdcard file triggers magiskinit
        // hexpatch fallback (no /sdcard symlink in system root).
        assert!(b.contains("\"add 0644 sdcard sdcard.empty\""));
        assert!(b.contains("SDCARD_TRIGGER_ADDED=1"));
        assert!(REQUIRED_MANIFEST_ENTRIES.contains(&"sdcard"));
    }

    #[test]
    fn guest_patch_dir_is_unique_per_run_beta136() {
        // beta.135 real-device failure: fixed dir held root-owned
        // files from a previous run; `mkdir -p <dir> && rm -rf
        // <dir>/*` answered Permission denied (exit 1) and the run
        // aborted before the gzip patch ever ran.
        let d1 = guest_patch_dir("1000-11");
        let d2 = guest_patch_dir("2000-11");
        assert_ne!(d1, d2);
        assert!(d1.starts_with("/data/local/tmp/laiyu-magisk-patch-"));
        assert_ne!(d1, GUEST_DIR_LEGACY);
        // Setup: stale-dir cleanup is best-effort and runs BEFORE
        // mkdir, joined by `;` (never `&&`), so rm Permission
        // denied cannot abort; exit status is mkdir's.
        let cmd = guest_patch_setup_cmd(&d1);
        assert!(cmd.contains("rm -rf /data/local/tmp/laiyu-magisk-patch /data/local/tmp/laiyu-magisk-patch-* 2>/dev/null; mkdir -p "));
        assert!(cmd.ends_with(&d1));
        assert!(!cmd.contains("&& rm"));
        // Phase scripts cd into this run's unique dir.
        assert!(guest_phase_a_script(Some("lz4_legacy"), &d1)
            .contains(&format!("cd {} || exit 10", d1)));
        assert!(guest_phase_b_script(&d1)
            .contains(&format!("cd {} || exit 10", d1)));
        // Zygisk helper scripts also get unique guest names.
        assert_ne!(
            guest_script_path("laiyu_enable_zygisk", "1000-11"),
            guest_script_path("laiyu_enable_zygisk", "2000-11")
        );
    }

    #[cfg(unix)]
    #[test]
    fn setup_cmd_survives_undeletable_stale_dir_beta136() {
        // Real fixture: legacy dir with a file inside a read-only
        // (0555) directory — rm cannot delete it (Permission
        // denied, same shape as root-owned leftovers for the
        // shell user). The setup command must still exit 0 and
        // create the fresh unique dir.
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!(
            "laiyu-beta136-fixture-{}",
            unique_stamp()
        ));
        let legacy = base.join("laiyu-magisk-patch");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("busybox"), b"x").unwrap();
        std::fs::set_permissions(&legacy, std::fs::Permissions::from_mode(0o555)).unwrap();
        let fresh = base.join("laiyu-magisk-patch-999-1");
        let cmd = format!(
            "rm -rf {l} {l}-* 2>/dev/null; mkdir -p {f}",
            l = legacy.display(),
            f = fresh.display()
        );
        let out = std::process::Command::new("sh")
            .args(["-c", &cmd])
            .output()
            .unwrap();
        assert!(out.status.success(), "setup must not abort: {:?}", out);
        assert!(fresh.is_dir());
        let _ = std::fs::set_permissions(&legacy, std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn guidance_copy_is_running_device_and_consistent() {
        assert!(ROOT_GUIDANCE.contains("运行中"));
        assert!(ROOT_GUIDANCE.contains("LaiyuPhone"));
        assert!(!ROOT_GUIDANCE.contains("停机"));
        assert!(!ROOT_GUIDANCE.contains("停止手机"));
        assert!(!ROOT_GUIDANCE.contains("27+"));
        assert!(NOT_RUNNING_ERROR.contains("先启动手机"));
        assert!(!NOT_RUNNING_ERROR.contains("must be stopped"));
    }

    #[test]
    fn marker_parsing() {
        let out = "noise\nCPIO_STATUS=0\nRAMDISK_CPIO_SIZE=12345\n";
        assert_eq!(parse_marker(out, "CPIO_STATUS=").as_deref(), Some("0"));
        assert_eq!(parse_marker(out, "RAMDISK_CPIO_SIZE=").as_deref(), Some("12345"));
        assert_eq!(parse_marker(out, "NOPE="), None);
    }

    #[test]
    fn apk_lib_dir_mapping() {
        assert_eq!(apk_lib_dir("x86_64"), Some("lib/x86_64"));
        assert_eq!(apk_lib_dir("arm64-v8a"), Some("lib/arm64-v8a"));
        assert_eq!(apk_lib_dir("riscv64"), None);
    }

    #[test]
    fn classify_beta131_toybox_su_failure() {
        // The user's exact beta.131 failure: stock toybox su.
        let p = RootProbes {
            magisk_direct: "magisk: inaccessible or not found".into(),
            su_magisk: "su: invalid uid/gid '-c'".into(),
            pidof_magiskd: "".into(),
            ls_su: "ls: /system/bin/su: No such file or directory".into(),
        };
        let class = classify_root_probes(&p);
        assert_eq!(class, RootProbeClass::CoreAbsent);
        assert!(!class.retryable(), "classified failures must not retry-spam");
        assert!(class.summary().contains("Installed")); assert!(class.summary().contains("继续验证"));
    }

    #[test]
    fn classify_additional_setup_pending() {
        // Daemon actually running but su still toybox ->
        // additional setup, not core absent.
        let p = RootProbes {
            magisk_direct: "30.6:MAGISK:R".into(),
            su_magisk: "su: invalid uid/gid '-c'".into(),
            pidof_magiskd: "1234".into(),
            ls_su: "lrwxr-xr-x 1 root root 8 /system/bin/su -> ../magisk".into(),
        };
        let class = classify_root_probes(&p);
        assert_eq!(class, RootProbeClass::AdditionalSetupPending);
        assert!(class.summary().contains("附加设置"));
        assert!(class.summary().contains("继续验证 Magisk Root"));
        assert!(!class.retryable());
    }

    #[test]
    fn classify_verified_wrong_version_denied_daemon() {
        let base = RootProbes::default();
        assert_eq!(
            classify_root_probes(&RootProbes { su_magisk: "30.6:MAGISK:R".into(), ..base.clone() }),
            RootProbeClass::Verified
        );
        assert_eq!(
            classify_root_probes(&RootProbes { su_magisk: "26.4:MAGISK:R".into(), ..base.clone() }),
            RootProbeClass::WrongVersion("26.4".into())
        );
        assert_eq!(
            classify_root_probes(&RootProbes {
                su_magisk: "Permission denied".into(),
                magisk_direct: "30.6".into(),
                pidof_magiskd: "1234".into(),
                ..base.clone()
            }),
            RootProbeClass::SuDenied
        );
        let daemon = classify_root_probes(&RootProbes {
            su_magisk: "magisk daemon not ready".into(),
            ..base
        });
        assert_eq!(daemon, RootProbeClass::DaemonNotReady);
        assert!(daemon.retryable(), "only daemon-not-ready retries");
    }

    #[test]
    fn classify_beta132_permission_denied_is_core_absent() {
        // User's exact beta.132 state: Installed N/A, no daemon.
        // beta.132 read `ls /data/adb/magisk` -> Permission denied
        // as core present; that output is not even a probe now.
        // Direct version string + su symlink without a daemon is
        // still core absent, never additional setup.
        let p = RootProbes {
            magisk_direct: "30.6:MAGISK:R".into(),
            su_magisk: "su: invalid uid/gid '-c'".into(),
            pidof_magiskd: "".into(),
            ls_su: "lrwxr-xr-x 1 root root 8 /system/bin/su -> ../magisk".into(),
        };
        assert_eq!(classify_root_probes(&p), RootProbeClass::CoreAbsent);
        // Denied su without daemon: core absent too.
        let p2 = RootProbes {
            su_magisk: "Permission denied".into(),
            magisk_direct: "30.6".into(),
            ..RootProbes::default()
        };
        assert_eq!(classify_root_probes(&p2), RootProbeClass::CoreAbsent);
    }

    #[test]
    fn beta139_shell_grant_after_su_denied() {
        // User's exact beta.138 state: hexpatch fallback worked,
        // magiskd running (pid 391), magisk -v 30.6:MAGISK:R,
        // but Shell uid 2000 was never granted -> su_denied.
        let denied = RootProbes {
            magisk_direct: "30.6:MAGISK:R".into(),
            su_magisk: "Permission denied".into(),
            pidof_magiskd: "391".into(),
            ls_su: "lrwxr-xr-x 1 root root 8 /system/bin/su -> ../magisk".into(),
        };
        let class = classify_root_probes(&denied);
        assert_eq!(class, RootProbeClass::SuDenied);
        // Core proven -> automatic grant must be attempted, and
        // the failure text must not claim a patch failure.
        assert!(should_attempt_shell_su_grant(&class, &denied));
        assert!(class.summary().contains("Installed"));
        assert!(class.summary().contains("不需要重新打补丁"));
        // Grant command: permanent allow for Shell + Apps&ADB.
        let cmd = shell_su_grant_cmd();
        assert!(cmd.contains("REPLACE INTO policies (uid,policy,until,logging,notification)"));
        assert!(cmd.contains("VALUES(2000,2,0,1,1)"), "{}", cmd);
        assert!(cmd.contains("'root_access',3"), "{}", cmd);
        // After the grant, the re-probe verifies -> root success,
        // no failure UI, post-root flow (Zygisk/IMEI) continues.
        let granted = RootProbes {
            su_magisk: "30.6:MAGISK:R".into(),
            ..denied.clone()
        };
        assert_eq!(classify_root_probes(&granted), RootProbeClass::Verified);
        assert!(!should_attempt_shell_su_grant(
            &RootProbeClass::Verified,
            &granted
        ));
        // Grant failed to take effect: still su_denied (accurate).
        assert_eq!(classify_root_probes(&denied), RootProbeClass::SuDenied);
    }

    #[test]
    fn beta139_grant_gate_excludes_absent_wrong_and_verified() {
        // Core absent: no daemon, never grant (nothing to grant in).
        let absent = RootProbes {
            magisk_direct: "30.6:MAGISK:R".into(),
            su_magisk: "Permission denied".into(),
            ..RootProbes::default()
        };
        assert_eq!(classify_root_probes(&absent), RootProbeClass::CoreAbsent);
        assert!(!should_attempt_shell_su_grant(
            &RootProbeClass::CoreAbsent,
            &absent
        ));
        // Wrong version daemon: re-patch path, no grant.
        let wrong = RootProbes {
            magisk_direct: "26.4:MAGISK:R".into(),
            su_magisk: "Permission denied".into(),
            pidof_magiskd: "391".into(),
            ..RootProbes::default()
        };
        assert!(!should_attempt_shell_su_grant(
            &RootProbeClass::SuDenied,
            &wrong
        ));
        // Additional-setup shape with proven core: grant attempt is
        // harmless and may unblock su without the App dance.
        let pending = RootProbes {
            magisk_direct: "30.6:MAGISK:R".into(),
            su_magisk: "su: invalid uid/gid '-c'".into(),
            pidof_magiskd: "391".into(),
            ..RootProbes::default()
        };
        let class = classify_root_probes(&pending);
        assert_eq!(class, RootProbeClass::AdditionalSetupPending);
        assert!(should_attempt_shell_su_grant(&class, &pending));
        assert!(magiskd_running(&pending));
        assert!(!magiskd_running(&absent));
    }

    #[test]
    fn manifest_and_provenance_validation() {
        // Real magiskboot 30.6 output (beta.134): top-level `ls`
        // is non-recursive; nested payload only appears in the
        // merged subdir listings. Top-level block below is the
        // user's 2026-12-14 magisk-root.log verbatim; subdir
        // blocks are from local reproduction with the bundled
        // Magisk APK (scripts/repro-magisk-manifest.sh).
        let top = "MANIFEST_BEGIN\nLoading cpio: [ramdisk.cpio]\n\
            d---------\t0\t0\t0 B\t0:0\t.backup\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tdebug_ramdisk\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tdev\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tfirst_stage_ramdisk\n\
            -rwxr-x---\t0\t0\t278 KB\t0:0\tinit\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tlib\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tmetadata\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tmnt\n\
            drwxr-x---\t0\t0\t0 B\t0:0\toverlay.d\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tproc\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tsecond_stage_resources\n\
            -rw-r--r--\t0\t0\t0 B\t0:0\tsdcard\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tsys\n\
            drwxr-xr-x\t0\t0\t0 B\t0:0\tsystem\n";
        let sub = "Loading cpio: [ramdisk.cpio]\n\
            drwxr-x---\t0\t0\t0 B\t0:0\toverlay.d\n\
            drwxr-x---\t0\t0\t0 B\t0:0\toverlay.d/sbin\n\
            Loading cpio: [ramdisk.cpio]\n\
            drwxr-x---\t0\t0\t0 B\t0:0\toverlay.d/sbin\n\
            -rw-r--r--\t0\t0\t1.60 KB\t0:0\toverlay.d/sbin/init-ld.xz\n\
            -rw-r--r--\t0\t0\t168 KB\t0:0\toverlay.d/sbin/magisk.xz\n\
            -rw-r--r--\t0\t0\t26.3 KB\t0:0\toverlay.d/sbin/stub.xz\n\
            Loading cpio: [ramdisk.cpio]\n\
            d---------\t0\t0\t0 B\t0:0\t.backup\n\
            ----------\t0\t0\t120 B\t0:0\t.backup/.magisk\n\
            ----------\t0\t0\t99 B\t0:0\t.backup/.rmlist\n\
            -rwxr-x---\t0\t0\t64 B\t0:0\t.backup/init.xz\n\
            MANIFEST_END\n";
        // beta.135 aligned config: official avd_patch 3 lines.
        let cfg = "KEEPVERITY=true\nKEEPFORCEENCRYPT=true\nPREINITDEVICE=vdd1\n";
        // Counter-example (beta.133 false-kill): top-level-only
        // manifest must fail, and the error must carry readings.
        let top_only = parse_manifest(&format!("{}MANIFEST_END\n", top));
        assert_eq!(top_only.len(), 14);
        let err = validate_patch_manifest(&top_only, cfg, Some(278360), Some(278360), Some(1))
            .unwrap_err();
        assert!(err.contains("PATCHED_CPIO_STATUS=1"), "{}", err);
        assert!(err.contains("278360"), "{}", err);
        // Merged recursive manifest passes; duplicates deduped.
        let manifest = parse_manifest(&format!("{}{}", top, sub));
        assert_eq!(manifest.len(), 14 + 7);
        assert!(validate_patch_manifest(&manifest, cfg, Some(278360), Some(278360), Some(1)).is_ok());
        assert!(validate_patch_manifest(&manifest, "KEEPVERITY=false\n", Some(100), Some(100), Some(1)).is_err());
        // Unaligned 6-line boot_patch config must fail (beta.135).
        let cfg6 = "KEEPVERITY=true\nKEEPFORCEENCRYPT=true\nRECOVERYMODE=false\nVENDORBOOT=false\nPREINITDEVICE=vdd1\nSHA1=abc\n";
        let err6 = validate_patch_manifest(&manifest, cfg6, Some(278360), Some(278360), Some(1)).unwrap_err();
        assert!(err6.contains("配置对齐"), "{}", err6);
        assert!(validate_patch_manifest(&manifest, cfg, Some(99), Some(100), Some(1)).is_err());
        let prov = PatchProvenance {
            magisk_version: "30.6".into(), stock_sha256: "aaa".into(),
            patched_sha256: "bbb".into(), patched_size: 42, cpio_status: 1,
            created_at: "2026-12-14T00:00:00Z".into(),
            format: "gzip".into(), manifest,
        };
        assert_eq!(PatchProvenance::from_text(&prov.to_text()), Some(prov.clone()));
        // Beta.134 sidecar (no format line) parses with empty
        // format and is invalidated by the format gate below.
        let old_text = prov.to_text().replace("format=gzip\n", "");
        assert_eq!(PatchProvenance::from_text(&old_text).unwrap().format, "");
    }

    #[test]
    fn summary_block_carries_patch_and_classification() {
        let probes = RootProbes {
            magisk_direct: "magisk: inaccessible or not found".into(),
            su_magisk: "su: invalid uid/gid '-c'".into(),
            pidof_magiskd: "".into(),
            ls_su: "ls: /system/bin/su: No such file or directory".into(),
        };
        let block = root_summary_block(
            "本次新打补丁（PATCH_OK）",
            true,
            Some(1),
            Some(12345),
            Some("abc123"),
            std::path::Path::new("/data/phone1/ramdisk-magisk.img"),
            &RootProbeClass::CoreAbsent,
            Some(&probes),
            Some(&BootEvidence {
                avd_name: "laiyu_gamma_vm".into(),
                build_type: "userdebug".into(),
                crypto_state: "unencrypted".into(),
                ..BootEvidence::default()
            }),
        );
        assert!(block.contains("本次新打补丁"));
        assert!(block.contains("已冷启动"));
        assert!(block.contains("12345"));
        assert!(block.contains("abc123"));
        assert!(block.contains("core_absent"));
        assert!(block.contains("pidof magiskd:"));
        assert!(block.contains("invalid uid/gid"));
        assert!(block.contains("开机证据判读"));
        assert!(block.contains("被绕过"));
        assert!(block.contains("laiyu_gamma_vm"));
    }

    #[test]
    fn boot_evidence_verdicts() {
        // Bypassed: no traces, no overlay.d/.backup anywhere.
        let bypassed = BootEvidence {
            avd_name: "laiyu_gamma_vm".into(),
            root_ls: "drwxr-xr-x 1 root root 0 system".into(),
            debug_ramdisk_ls: "-rwxr-x--- 1 root root 0 init".into(),
            build_type: "userdebug".into(),
            ..BootEvidence::default()
        };
        assert_eq!(bypassed.verdict(), BootEvidenceVerdict::RamdiskBypassed);
        assert!(!bypassed.envfix_applicable());
        // Abandoned: logcat magiskinit lines, userdebug -> EnvFix.
        let abandoned = BootEvidence {
            logcat_magisk: "01-01 00:00:01.000 1 1 I magiskinit: Magisk 30.6".into(),
            build_type: "userdebug".into(),
            ..BootEvidence::default()
        };
        assert_eq!(abandoned.verdict(), BootEvidenceVerdict::MagiskinitAbandoned);
        assert!(abandoned.envfix_applicable());
        // beta.137: user build (user's google_apis image) still
        // EnvFix-applicable; adb root refusal decides at runtime.
        let prod = BootEvidence { build_type: "user".into(), ..abandoned.clone() };
        assert!(prod.envfix_applicable());
        // Adopted but silent: overlay.d present, no logcat.
        let adopted = BootEvidence {
            debug_ramdisk_ls: "drwxr-x--- 1 root root 0 overlay.d".into(),
            build_type: "userdebug".into(),
            ..BootEvidence::default()
        };
        assert_eq!(adopted.verdict(), BootEvidenceVerdict::RamdiskAdoptedInconclusive);
        // beta.167: adopted-but-silent also EnvFixes (API 34 slow
        // boot can rotate magiskinit lines out of logcat).
        assert!(adopted.envfix_applicable());
    }

    #[test]
    fn reusable_patch_format_gate() {
        let dir = std::env::temp_dir().join(format!("laiyu-prov-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let patched = dir.join("ramdisk-magisk.img");
        let meta = dir.join("ramdisk-magisk.meta");
        std::fs::write(&patched, b"gzip-bytes").unwrap();
        let manifest: Vec<String> = REQUIRED_MANIFEST_ENTRIES.iter().map(|e| e.to_string()).collect();
        let prov = PatchProvenance {
            magisk_version: "30.6".into(), stock_sha256: "aaa".into(),
            patched_sha256: file_sha256_hex(&patched).unwrap(),
            patched_size: 10, cpio_status: 1,
            created_at: "2026-12-14T00:00:00Z".into(),
            format: "gzip".into(), manifest,
        };
        std::fs::write(&meta, prov.to_text()).unwrap();
        assert!(validate_reusable_patch(&patched, &meta).is_ok());
        // Beta.134 lz4 sidecar (no format) -> re-patch.
        std::fs::write(&meta, prov.to_text().replace("format=gzip\n", "")).unwrap();
        let err = validate_reusable_patch(&patched, &meta).unwrap_err();
        assert!(err.contains("gzip"), "{}", err);
        assert!(err.contains("重新打补丁"), "{}", err);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cpio_entry(name: &str, mode: u32, data: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"070701");
        for val in [1u32, mode, 0, 0, 1, 0, data.len() as u32, 0, 0, 0, 0, (name.len() + 1) as u32, 0] {
            v.extend_from_slice(format!("{:08x}", val).as_bytes());
        }
        v.extend_from_slice(name.as_bytes());
        v.push(0);
        while v.len() % 4 != 0 { v.push(0); }
        v.extend_from_slice(data);
        while v.len() % 4 != 0 { v.push(0); }
        v
    }
    fn cpio_trailer() -> Vec<u8> {
        let mut v = cpio_entry("TRAILER!!!", 0, &[]);
        while v.len() % 512 != 0 { v.push(0); }
        v
    }

    #[test]
    fn merge_concatenated_cpio_archives() {
        // beta.136 fixture shape: generic archive (init) +
        // vendor archive (first_stage_ramdisk/fstab.ranchu),
        // later archive wins on collision.
        let mut img = Vec::new();
        img.extend(cpio_entry("init", 0o100750, b"stock-init"));
        img.extend(cpio_entry("first_stage_ramdisk", 0o40755, &[]));
        img.extend(cpio_trailer());
        img.extend(cpio_entry("first_stage_ramdisk/fstab.ranchu", 0o100644, b"fstab"));
        img.extend(cpio_entry("init", 0o100750, b"vendor-init"));
        img.extend(cpio_trailer());
        let m = merge_cpio_archives(&img).unwrap();
        assert_eq!(m.archives, 2);
        assert_eq!(m.entries, 3);
        assert!(m.has_fstab_ranchu);
        let text = String::from_utf8_lossy(&m.bytes);
        assert_eq!(text.matches("TRAILER!!!").count(), 1);
        assert!(text.contains("fstab.ranchu"));
        assert!(text.contains("vendor-init"));
        assert!(!text.contains("stock-init"));
    }

    #[test]
    fn lz4_legacy_literal_block() {
        // One literal-only block: token 0x50, 5 literals.
        let mut img = vec![0x02, 0x21, 0x4c, 0x18];
        img.extend_from_slice(&6u32.to_le_bytes());
        img.push(0x50);
        img.extend_from_slice(b"hello");
        assert_eq!(lz4_legacy_decompress(&img).unwrap(), b"hello");
    }

    #[test]
    fn envfix_applicable_on_user_build() {
        // beta.136: google_apis image reported build type user;
        // the old userdebug gate skipped EnvFix entirely.
        let ev = BootEvidence {
            logcat_magisk: "W magiskinit: First Stage Init".into(),
            build_type: "user".into(),
            ..Default::default()
        };
        assert!(ev.envfix_applicable());
    }

    #[test]
    fn env_build_cmd_complete() {
        let cmd = env_build_cmd("/data/local/tmp/x");
        for f in ["magisk", "magiskinit", "magiskboot", "busybox",
                  "util_functions.sh", "boot_patch.sh", "addon.d.sh", "app_functions.sh"] {
            assert!(cmd.contains(f), "missing {}", f);
        }
        // beta.138: stub.apk not pre-seeded; old copy removed.
        assert!(!cmd.contains("cp /data/local/tmp/x/stub.apk"));
        assert!(cmd.contains("rm -f /data/adb/magisk/stub.apk"));
    }
}
