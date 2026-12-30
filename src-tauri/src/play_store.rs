//! One-click Play Store install for google_apis phones (beta.147,
//! API 34 support beta.167).
//!
//! The google_apis image ships Play services but no Play Store: its
//! `com.android.vending` is a LicenseChecker stub signed with the
//! Android test certificate, so a plain `adb install` of the store
//! is refused as a signature-mismatched update, and the store also
//! needs privileged-system-app permissions to install apps. Play
//! services/GSF in the image are test-signed too, while the store
//! is Google-signed, and Google's components check each other's
//! signatures. The working route (same as ModAVD's documented
//! classic-instance procedure) is to take five files from Google's
//! official `google_apis_playstore` image of the same Android
//! version — Phonesky, PrebuiltGmsCore, GoogleServicesFramework,
//! PartnerSetupPrebuilt, play_store_fsi_cert.der — verify each
//! SHA-256, package them as a Magisk systemless module
//! (`system/product/...` + `system/system_ext/...`, `.replace`
//! hides the LicenseChecker stub) direct-installed into
//! `/data/adb/modules/laiyu_playstore` like the IMEI module, then
//! one automatic guest reboot. Nothing Google-proprietary is
//! bundled or redistributed by Laiyu: on click, the official image
//! zip for the phone's API level is downloaded from Google's
//! dl.google.com, hash-checked against the pin below, and only the
//! product/system_ext partition slices are extracted from
//! `system.img` and pushed one at a time, where a root script
//! re-verifies every file hash before copying. The beta.147-151
//! writable-system overlay route is dead on these images (real
//! device 2026-12-23: `adb remount` overlay `No space left on
//! device`, verity stayed enforcing, partitions Permission
//! denied), so no verity/remount/overlay is touched at all. Every
//! stage failure names its stage with the raw error tail, the
//! download resumes and honours the Windows system proxy, and
//! host/guest disk space is preflighted.
//!
//! Supported: android-34 (Android 14, r14, ext4 partitions) and
//! android-35 (Android 15, r09, erofs partitions), x86_64 only,
//! version-aware selection by the guest's ro.build.version.sdk.
//! Other Android versions / ABIs are refused with the reason
//! shown; no ARM support is claimed. The device is not Play
//! Protect certified: signing in may require registering the GSF
//! ID at google.com/android/uncertified, and Play Integrity will
//! most likely fail. That is stated in the result message, not
//! hidden.

use std::io::Read;
use std::path::PathBuf;

pub const SUPPORTED_ABI: &str = "x86_64";

/// One partition slice of system.img, extracted host-side and
/// pushed on its own so the guest never holds the whole image.
pub struct Slice {
    pub part: &'static str,
    pub offset: u64,
    pub size: u64,
}

/// A pinned official google_apis_playstore image for one API
/// level. All numbers measured from the downloaded image whose
/// SHA-1 matches Google's sys-img repository XML pin; partition
/// offsets/sizes parsed from the image's GPT + liblp metadata.
pub struct PlayImage {
    pub sdk: &'static str,
    /// Human label, e.g. "Android 14（API 34）".
    pub label: &'static str,
    pub zip_name: &'static str,
    pub zip_url: &'static str,
    pub zip_size: u64,
    /// SHA-1 from Google's sys-img repository XML.
    pub zip_sha1: &'static str,
    /// SHA-256 measured on the zip whose SHA-1 matches the pin.
    pub zip_sha256: &'static str,
    /// Partition filesystem: guest mount type + host magic check.
    /// API 34 partitions are ext4, API 35 are erofs (measured).
    pub fs_type: &'static str,
    /// (guest path under /, sha256 in the Play image)
    pub files: [(&'static str, &'static str); 5],
    /// Total size of the five delta files (measured).
    pub files_total: u64,
    /// beta.170: official-signed PrebuiltGmail in the same image
    /// (guest path, sha256, size), measured 2026-12-27 from the
    /// pinned zips (apksigner: Google cert f0fd6c5b...). The
    /// google_apis image's own /product/app/PrebuiltGmail is
    /// debug-signed (cert 1975...) and GMS 26.49 rejects it
    /// ("debug cert rejected"), so Gmail flash-exits and a Play
    /// reinstall never replaces the system copy.
    pub gmail_apk: (&'static str, &'static str, u64),
    /// beta.171: official-signed Velvet (Google app,
    /// com.google.android.googlequicksearchbox) in the same
    /// image (guest path, sha256, size), measured 2026-12-30
    /// from the pinned zips. Hypothesis under test: the
    /// google_apis image's own Velvet is debug/test-signed and
    /// crashes ("Google keeps stopping", beta.168 re-enable
    /// brought the dialog back; beta.169/170 disable it).
    /// Unlike Gmail this is NOT yet proven by a Velvet
    /// "debug cert rejected" log line; the repair records
    /// Velvet's signing cert + logcat before/after so the
    /// hypothesis is confirmed or refuted on device.
    pub velvet_apk: (&'static str, &'static str, u64),
    /// Slices in file order (system_ext sits before product).
    pub slices: [Slice; 2],
}

impl PlayImage {
    /// Guest free space required on /data: the largest slice
    /// pushed plus the module it is copied into, plus headroom.
    /// The slice is deleted right after its files are copied, so
    /// peak is one slice + the module, never both slices + module.
    pub fn guest_free_needed(&self) -> u64 {
        let largest = self.slices.iter().map(|s| s.size).max().unwrap_or(0);
        largest + self.files_total + 200 * 1024 * 1024
    }
    /// module.prop description line.
    pub fn module_description(&self) -> String {
        format!(
            "Play Store five-file delta from Google official google_apis_playstore android-{} x86_64 image (systemless, beta.167)",
            self.sdk
        )
    }
}

/// Official image: system-images;android-35;google_apis_playstore;x86_64 r09.
pub const IMAGE_35: PlayImage = PlayImage {
    sdk: "35",
    label: "Android 15（API 35）",
    zip_name: "x86_64-35_r09.zip",
    zip_url: "https://dl.google.com/android/repository/sys-img/google_apis_playstore/x86_64-35_r09.zip",
    zip_size: 1_762_061_559,
    zip_sha1: "2f0054868e6aab3c098acd3decba17a82aed4176",
    zip_sha256: "1fb5e5fd1c4b1b54bfe5558f6f361d6c10e13786acff630153e0542df356dfe6",
    fs_type: "erofs",
    files: [
        ("product/priv-app/Phonesky/Phonesky.apk", "4d26dfb70aa712a474e9160c3fb11d01461d3b6cb30a4a9519201ba6696313dc"),
        ("product/priv-app/PrebuiltGmsCore/PrebuiltGmsCore.apk", "1dfb9dd903cc34b62294f2887871f96c8490ac88eb5d063d7a5dff71365e7752"),
        (
            "system_ext/priv-app/GoogleServicesFramework/GoogleServicesFramework.apk",
            "238f306eb78193605bd5a72d4845a8ce635cda3fceebc4df077d5491481cc07b",
        ),
        (
            "product/priv-app/PartnerSetupPrebuilt/PartnerSetupPrebuilt.apk",
            "d0c767b858a3f5f9bb1b08f5df9d4f3ccc3268ab2faf34d41bbd56e4be954ff0",
        ),
        (
            "product/etc/security/fsverity/play_store_fsi_cert.der",
            "37aabd485044e3af6d84755268faf8392e226ca0d188be6a80335525ce0ec6ff",
        ),
    ],
    files_total: 325_078_736,
    gmail_apk: ("product/app/PrebuiltGmail/PrebuiltGmail.apk", "fbea0af592838834fe5cbeb6d1dc9b2ba5985cf833721c7f96649b2328fdad90", 147_603_645),
    velvet_apk: ("product/priv-app/Velvet/Velvet.apk", "bcdb6254fb3030fa888c13338aa91cf0ff06d6cc855816937715c08e25acd622", 280_684_289),
    slices: [
        Slice { part: "system_ext", offset: 732_954_624, size: 113_352_704 },
        Slice { part: "product", offset: 847_249_408, size: 1_294_381_056 },
    ],
};

/// Official image: system-images;android-34;google_apis_playstore;x86_64 r14
/// (beta.167; user api34 phone refused by the API-35-only gate).
/// Partitions are ext4 (magic EF53 at 1080), not erofs.
pub const IMAGE_34: PlayImage = PlayImage {
    sdk: "34",
    label: "Android 14（API 34）",
    zip_name: "x86_64-34_r14.zip",
    zip_url: "https://dl.google.com/android/repository/sys-img/google_apis_playstore/x86_64-34_r14.zip",
    zip_size: 1_510_752_654,
    zip_sha1: "01d32617fd1937e540faf8731d70cf50e35af854",
    zip_sha256: "22e7797a7e14d346bc6ed867d84ed423beaf4364db567edaa97f85a99558cf80",
    fs_type: "ext4",
    files: [
        ("product/priv-app/Phonesky/Phonesky.apk", "2616771999b1cde77fd000ae17a43784dded1f76b21ec12881137c84d5313dd2"),
        ("product/priv-app/PrebuiltGmsCore/PrebuiltGmsCore.apk", "63aaf087cdfad32fd9eca45f36966afe2f44db7e125e099f3e344ca99cee13c2"),
        (
            "system_ext/priv-app/GoogleServicesFramework/GoogleServicesFramework.apk",
            "58999d24e4dbdde61f90b59a89c86edabc69e0908ddaaa2742091493d7e3b975",
        ),
        (
            "product/priv-app/PartnerSetupPrebuilt/PartnerSetupPrebuilt.apk",
            "20190a60924f36baae9ef9b7687691c445dd9a764b42c4751474293baf5ea15c",
        ),
        (
            "product/etc/security/fsverity/play_store_fsi_cert.der",
            "37aabd485044e3af6d84755268faf8392e226ca0d188be6a80335525ce0ec6ff",
        ),
    ],
    files_total: 225_197_411,
    gmail_apk: ("product/app/PrebuiltGmail/PrebuiltGmail.apk", "8f1b72d9a53a5d506421449e58f535ef933b38e371f91eb09e2638da3d7a48bf", 128_426_513),
    velvet_apk: ("product/priv-app/Velvet/Velvet.apk", "450640b6a48a1d3f725c7a15cd085676fc3ccf0cf2d5b5ec68544f5d4f58f577", 261_940_032),
    slices: [
        Slice { part: "system_ext", offset: 970_981_376, size: 162_566_144 },
        Slice { part: "product", offset: 1_134_559_232, size: 1_955_037_184 },
    ],
};

/// Version-aware image selection by guest ro.build.version.sdk.
pub fn image_for_sdk(sdk: &str) -> Option<&'static PlayImage> {
    match sdk.trim() {
        "34" => Some(&IMAGE_34),
        "35" => Some(&IMAGE_35),
        _ => None,
    }
}

pub const GUEST_DIR: &str = "/data/local/tmp/laiyu-playstore";

#[derive(Debug, PartialEq, Eq)]
pub enum VendingState {
    /// Real Play Store (Phonesky path or a /data/app update of it).
    Installed,
    /// Only the google_apis LicenseChecker stub.
    StubOnly,
    Absent,
}

/// Classify `pm path com.android.vending` output.
pub fn classify_vending(pm_path_output: &str) -> VendingState {
    let mut saw_stub = false;
    for line in pm_path_output.lines() {
        let path = line.trim().strip_prefix("package:").unwrap_or("").trim();
        if path.is_empty() {
            continue;
        }
        if path.contains("LicenseChecker") {
            saw_stub = true;
        } else {
            return VendingState::Installed;
        }
    }
    if saw_stub {
        VendingState::StubOnly
    } else {
        VendingState::Absent
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PlayDecision {
    /// Already installed: just open it.
    OpenExisting,
    Install,
    UnsupportedAbi,
    UnsupportedSdk,
    NoPlayServices,
}

/// Decide what a click does. A real store always wins (open it);
/// install only on a pinned android-34/35 x86_64 google_apis
/// image (Play services present proves the google_apis family).
pub fn decide(
    vending: &VendingState,
    abi: &str,
    sdk: &str,
    gms_present: bool,
) -> PlayDecision {
    if *vending == VendingState::Installed {
        return PlayDecision::OpenExisting;
    }
    if abi.trim() != SUPPORTED_ABI {
        return PlayDecision::UnsupportedAbi;
    }
    if image_for_sdk(sdk).is_none() {
        return PlayDecision::UnsupportedSdk;
    }
    if !gms_present {
        return PlayDecision::NoPlayServices;
    }
    PlayDecision::Install
}

/// Magisk module identity (beta.152 systemless route).
pub const MODULE_ID: &str = "laiyu_playstore";
pub const MODULE_DIR: &str = "/data/adb/modules/laiyu_playstore";
pub const MODULE_UPDATE_DIR: &str = "/data/adb/modules_update/laiyu_playstore";
pub const MODULE_VERSION_CODE: u32 = 2;

/// module.prop for the Play module (version-aware description).
pub fn module_prop(image: &PlayImage) -> String {
    format!(
        "id={}\nname=Laiyu Play Store\nversion=1.1\nversionCode={}\nauthor=Laiyu\ndescription={}\n",
        MODULE_ID,
        MODULE_VERSION_CODE,
        image.module_description()
    )
}

/// Module-relative path for a guest path: Magisk maps
/// `system/product/...` to `/product/...` and
/// `system/system_ext/...` to `/system_ext/...`.
pub fn module_rel_path(guest_path: &str) -> String {
    format!("system/{}", guest_path)
}

/// Stage-tagged error shown to the user: which stage failed is
/// never left to guesswork (beta.149 failures arrived blank).
pub fn stage_err(stage: &str, msg: &str) -> String {
    format!("【阶段：{}】{}", stage, msg.trim())
}

/// Last `n` non-empty lines of a command output, for error tails.
pub fn tail_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    let from = lines.len().saturating_sub(n);
    lines[from..].join("\n")
}

/// Parse available bytes from `df -k /data` output (toybox df).
/// Handles the wrapped-filesystem-name form (5 fields).
pub fn parse_df_avail_bytes(df_output: &str) -> Option<u64> {
    let line = df_output.lines().rev().find(|l| !l.trim().is_empty())?;
    let fields: Vec<&str> = line.split_whitespace().collect();
    let avail_kb: u64 = match fields.len() {
        n if n >= 6 => fields[3].parse().ok()?,
        5 => fields[2].parse().ok()?,
        _ => return None,
    };
    Some(avail_kb * 1024)
}

/// Progress stage names for the automatic restart (beta.151:
/// the user said 那你需要自动重启呀 — one click must restart the
/// phone itself instead of telling the user to restart and
/// re-click; beta.152 keeps exactly one guest reboot, after the
/// module is in place, so Magisk magic-mounts it at boot).
pub const STAGE_AUTO_RESTART: &str = "自动重启中";
pub const STAGE_WAIT_BOOT: &str = "等待开机";
pub const STAGE_RESUME: &str = "继续安装";

/// How long to wait for sys.boot_completed=1 after the automatic
/// restart before giving up with a stage-tagged error.
pub const BOOT_TIMEOUT_SECS: u64 = 300;

/// Stage-tagged boot-timeout error (never a hang, never blank).
pub fn boot_timeout_err(timeout_secs: u64) -> String {
    stage_err(
        STAGE_WAIT_BOOT,
        &format!(
            "自动重启后等待手机开机超时（{} 秒，sys.boot_completed 未变为 1）。手机可能仍在开机或已卡住；Play 模块已装入，等手机开机后再次点击「安装 Play 商店」会直接打开（不用重新下载）。",
            timeout_secs
        ),
    )
}

#[derive(Debug, PartialEq, Eq)]
pub enum DownloadPlan {
    Fresh,
    ResumeFrom(u64),
    /// Leftover is larger than the pinned size: discard it.
    DiscardOversize,
}

pub fn download_plan(part_size: u64, total: u64) -> DownloadPlan {
    if part_size == 0 {
        DownloadPlan::Fresh
    } else if part_size < total {
        DownloadPlan::ResumeFrom(part_size)
    } else {
        DownloadPlan::DiscardOversize
    }
}

/// Parse the Windows system proxy from `reg query
/// HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`
/// output. curl ignores the WinINET proxy, so on a machine whose
/// only route out is the system proxy the download used to hang or
/// fail with no hint. Returns an http:// proxy URL for curl.
pub fn parse_reg_proxy(output: &str) -> Option<String> {
    let mut enabled = false;
    let mut server: Option<String> = None;
    for line in output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 3 && fields[0] == "ProxyEnable" {
            enabled = fields[2] != "0x0" && fields[2] != "0";
        }
        if fields.len() >= 3 && fields[0] == "ProxyServer" {
            server = Some(fields[2..].join(" "));
        }
    }
    if !enabled {
        return None;
    }
    let server = server?;
    // Per-protocol form: http=host:port;https=host:port;ftp=...
    let picked = if server.contains('=') {
        let mut https = None;
        let mut http = None;
        for entry in server.split(';') {
            if let Some(v) = entry.strip_prefix("https=") {
                https = Some(v.to_string());
            } else if let Some(v) = entry.strip_prefix("http=") {
                http = Some(v.to_string());
            }
        }
        https.or(http)?
    } else {
        server
    };
    let picked = picked.trim().to_string();
    if picked.is_empty() {
        return None;
    }
    if picked.contains("://") {
        Some(picked)
    } else {
        Some(format!("http://{}", picked))
    }
}

/// Partition filesystem magic check, host-side, catches a
/// changed image layout before anything is pushed. EROFS
/// superblock magic (0xE0F5E1E2, little-endian) at offset 1024
/// (API 35); ext4 magic 0xEF53 at offset 1080 (API 34).
pub fn fs_magic_ok(image: &PlayImage, slice_head: &[u8]) -> bool {
    match image.fs_type {
        "erofs" => {
            slice_head.len() >= 1028 && slice_head[1024..1028] == [0xE2, 0xE1, 0xF5, 0xE0]
        }
        "ext4" => slice_head.len() >= 1082 && slice_head[1080..1082] == [0x53, 0xEF],
        _ => false,
    }
}

/// Guest mount options for a partition slice. ext4 read-only
/// mounts must not replay the journal (noload); erofs is
/// read-only by construction.
pub fn mount_options(image: &PlayImage) -> &'static str {
    match image.fs_type {
        "ext4" => "ro,noload",
        _ => "ro",
    }
}

/// Stream `reader` (the zip's system.img entry) once, writing only
/// the slice byte ranges to the matching writers. Slices must be
/// sorted by offset and non-overlapping. Returns bytes read.
pub fn extract_slices<R: Read>(
    reader: &mut R,
    slices: &[Slice],
    writers: &mut [&mut dyn std::io::Write],
) -> Result<u64, String> {
    let mut pos: u64 = 0;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let chunk_start = pos;
        let chunk_end = pos + n as u64;
        for (i, slice) in slices.iter().enumerate() {
            let s0 = slice.offset;
            let s1 = slice.offset + slice.size;
            let lo = chunk_start.max(s0);
            let hi = chunk_end.min(s1);
            if lo < hi {
                let a = (lo - chunk_start) as usize;
                let b = (hi - chunk_start) as usize;
                writers[i]
                    .write_all(&buf[a..b])
                    .map_err(|e| e.to_string())?;
            }
        }
        pos = chunk_end;
    }
    Ok(pos)
}

/// Free bytes on the volume holding `path`, when the OS will say.
/// Windows is the shipping target; elsewhere `df -k` answers.
pub fn free_space_bytes(path: &std::path::Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        extern "system" {
            fn GetDiskFreeSpaceExW(
                dir: *const u16,
                free_avail: *mut u64,
                total: *mut u64,
                total_free: *mut u64,
            ) -> i32;
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            return Some(free);
        }
        None
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("df")
            .args(["-k", &path.to_string_lossy()])
            .output()
            .ok()?;
        parse_df_avail_bytes(&String::from_utf8_lossy(&out.stdout))
    }
}

/// Guest install script (run via Magisk su, one step per call:
/// `prepare`, `install-system_ext`, `install-product`,
/// `finalize`, `status`). beta.152 systemless route: the five
/// hash-verified delta files are assembled into a Magisk module
/// staging dir under GUEST_DIR, then `finalize` direct-installs
/// it into /data/adb/modules/<id> (same pattern as the IMEI
/// module — never modules_update staging, which an abrupt
/// power-off can lose), fixes ownership/permissions/SELinux
/// context, and syncs. No verity, remount, or overlay is touched:
/// that route is dead on this image (beta.151 real-device
/// failure). Every failure prints `FAIL[stage]: reason`.
pub fn guest_script(image: &PlayImage) -> String {
    let mut files = String::new();
    for (path, hash) in image.files.iter() {
        files.push_str(&format!("{} {}\n", path, hash));
    }
    format!(
        r#"#!/system/bin/sh
# Laiyu Play Store install (beta.167): five files from Google's
# official google_apis_playstore image for this phone's API
# level, hash-verified in-guest, packaged as a Magisk module.
W={guest}
MOD=$W/module
FILES="
{files}"
STUB=product/app/LicenseChecker
die() {{ echo "FAIL[$1]: $2"; exit 1; }}
stage() {{ echo "STAGE: $*"; }}
prepare() {{
  stage "准备 Play 模块目录"
  rm -rf "$MOD" || die "写入" "无法清理旧模块暂存目录 $MOD"
  mkdir -p "$MOD/system/$STUB" || die "写入" "无法创建模块目录 $MOD"
  # .replace hides the google_apis LicenseChecker stub (same
  # package name com.android.vending, test-signed) at boot.
  touch "$MOD/system/$STUB/.replace" || die "写入" "无法写入 .replace 隐藏占位应用"
  cat > "$MOD/module.prop" <<'PROP'
{prop}PROP
  grep -q "^id={mod_id}$" "$MOD/module.prop" || die "写入" "module.prop 写入不完整"
  echo "OK: prepared module staging"
}}
install_part() {{
  part=$1
  img=$W/$part.img
  mnt=$W/mnt-$part
  [ -d "$MOD" ] || die "写入" "模块暂存目录不存在（prepare 未执行）"
  [ -f "$img" ] || die "推送" "$img 不存在（$part 分区镜像未推送）"
  stage "挂载 $part 分区镜像"
  mkdir -p "$mnt" || die "写入" "无法创建挂载点 $mnt"
  lp=$(losetup -f -s -r "$img" 2>&1) || die "写入" "losetup $part 失败：$lp"
  if ! mount -t {fs_type} -o {mount_opts} "$lp" "$mnt" 2>&1; then
    losetup -d "$lp" 2>/dev/null
    die "写入" "mount {fs_type} $part 失败（见上方输出）"
  fi
  echo "$FILES" | grep "^$part/" > $W/files-$part.txt
  stage "校验 $part 文件哈希"
  while read -r f sum; do
    [ -n "$f" ] || continue
    got=$(sha256sum "$mnt/${{f#$part/}}" 2>/dev/null | cut -d' ' -f1)
    if [ "$got" != "$sum" ]; then
      umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null
      die "校验" "/$f 哈希不匹配（got ${{got:-nothing}}），未复制 $part 的任何文件"
    fi
  done < $W/files-$part.txt
  stage "复制 $part 文件进 Play 模块"
  while read -r f sum; do
    [ -n "$f" ] || continue
    d="$MOD/system/${{f%/*}}"
    mkdir -p "$d" || {{ umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null; die "写入" "创建模块目录 $d 失败（手机数据盘空间不足？）"; }}
    cp "$mnt/${{f#$part/}}" "$MOD/system/$f" \
      || {{ umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null; die "写入" "复制 $f 进模块失败（手机数据盘空间不足？）"; }}
    echo "copied system/$f"
  done < $W/files-$part.txt
  umount "$mnt" 2>/dev/null
  losetup -d "$lp" 2>/dev/null
  rm -f "$img"
  sync
  echo "OK: installed $part"
}}
finalize() {{
  stage "校验模块内 5 个文件哈希"
  echo "$FILES" | while read -r f sum; do
    [ -n "$f" ] || continue
    got=$(sha256sum "$MOD/system/$f" 2>/dev/null | cut -d' ' -f1)
    if [ "$got" != "$sum" ]; then
      echo "FAIL[校验]: 模块内 system/$f 哈希不匹配（got ${{got:-nothing}}），未装入 modules/"
      exit 1
    fi
    echo "play    system/$f"
  done || exit 1
  [ -f "$MOD/system/$STUB/.replace" ] || die "校验" "模块缺少隐藏占位应用的 .replace，未装入 modules/"
  [ -f "$MOD/module.prop" ] || die "校验" "模块缺少 module.prop，未装入 modules/"
  stage "装入 Magisk 模块目录（直装 modules/，不走暂存）"
  chown -R 0:0 "$MOD" || die "写入" "模块 chown 失败"
  find "$MOD" -type d -exec chmod 0755 {{}} + || die "写入" "模块目录 chmod 失败"
  find "$MOD" -type f -exec chmod 0644 {{}} + || die "写入" "模块文件 chmod 失败"
  chcon -R u:object_r:system_file:s0 "$MOD" 2>/dev/null || true
  rm -rf {mod_dir} {mod_update_dir} || die "写入" "无法清理旧 Play 模块"
  mkdir -p /data/adb/modules || die "写入" "无法创建 /data/adb/modules"
  mv "$MOD" {mod_dir} || die "写入" "模块移入 {mod_dir} 失败"
  rm -f {mod_dir}/disable {mod_dir}/remove {mod_dir}/update
  sync; sync /data 2>/dev/null || true; sync
  echo "OK: module installed at {mod_dir}"
  ls -a {mod_dir}
}}
status() {{
  echo "$FILES" | while read -r f sum; do
    [ -n "$f" ] || continue
    got=$(sha256sum "{mod_dir}/system/$f" 2>/dev/null | cut -d' ' -f1)
    if [ "$got" = "$sum" ]; then echo "play    system/$f"; elif [ -n "$got" ]; then echo "image   system/$f"; else echo "absent  system/$f"; fi
  done
  if [ -f "{mod_dir}/system/$STUB/.replace" ]; then echo "hidden  /$STUB"; else echo "present /$STUB"; fi
  echo "com.android.vending: $(pm path com.android.vending | head -1)"
}}
case "$1" in
  prepare) prepare ;;
  install-system_ext) install_part system_ext ;;
  install-product) install_part product ;;
  finalize) finalize ;;
  status) status ;;
  *) echo "usage: sh $0 prepare|install-system_ext|install-product|finalize|status"; exit 2 ;;
esac
"#,
        guest = GUEST_DIR,
        files = files,
        prop = module_prop(image),
        fs_type = image.fs_type,
        mount_opts = mount_options(image),
        mod_id = MODULE_ID,
        mod_dir = MODULE_DIR,
        mod_update_dir = MODULE_UPDATE_DIR,
    )
}

/// Minimal SHA-256 (FIPS 180-4) so the 1.7 GB zip can be pinned
/// without a new dependency. Known-answer tested below.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finish_hex()
}

pub fn sha256_file_hex(path: &PathBuf) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    // Heap buffer: a 1 MiB stack array overflows the Windows main
    // thread stack (1 MiB default) and crashed LaiyuPhone on click.
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finish_hex())
}

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Sha256 {
    fn new() -> Self {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = std::cmp::min(64 - self.buf_len, data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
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
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) = (
            self.state[0], self.state[1], self.state[2], self.state[3],
            self.state[4], self.state[5], self.state[6], self.state[7],
        );
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn finish_hex(mut self) -> String {
        let bit_len = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        // Append length without counting it in total.
        let len_bytes = bit_len.to_be_bytes();
        self.buf[56..64].copy_from_slice(&len_bytes);
        let block = self.buf;
        self.compress(&block);
        let mut out = String::with_capacity(64);
        for word in self.state.iter() {
            out.push_str(&format!("{:08x}", word));
        }
        out
    }
}

// ── Play sign-in black-screen fix (beta.159) ──
//
// Real-device evidence 2026-12-25: Play opens, sign-in progresses
// to "Verify your purchases instantly" (Use password / Use
// biometrics), tapping Use password gives a persistent black
// screen. That choice launches the device-credential confirmation
// (BiometricPrompt DEVICE_CREDENTIAL / ConfirmDeviceCredential);
// on a phone with no lockscreen credential set — and possibly a
// disabled keyguard, a disabled/missing WebView provider (the
// five-file delta ships no WebView), or host-GPU Vulkan rendering
// trouble — the prompt activity can come up black. The fix is
// applied on boot (Play phones only), when opening an installed
// store, after a fresh install, and from the diagnostics button:
// enable WebView providers + select one, force HWUI to the GL
// (skiagl) renderer instead of Vulkan, re-enable the keyguard,
// ensure a lockscreen PIN exists (1234, only when none is set —
// an existing credential is never touched), and enable GMS/GSF/
// vending. Every step is logged; diagnostics capture the focus
// activity + webviewupdate + filtered logcat so a recurrence is
// evidence, not another guess.

/// Lockscreen PIN set only when the phone has no credential yet,
/// so the Play "Use password" device-credential prompt has
/// something to confirm against. Shown to the user whenever set.
pub const FALLBACK_LOCK_PIN: &str = "1234";

/// Guest commands for the sign-in fix, in order. Each is harmless
/// when its package/prop is absent (failure is logged, not fatal).
pub fn sign_in_fix_commands(pin_cleared: bool) -> Vec<String> {
    // beta.169: lock commands depend on the 关闭锁屏PIN marker.
    // Cleared: actively re-assert lockscreen disabled (never
    // re-enable keyguard / restore PIN, which brought back the
    // Play "Verify your purchases" page). Not cleared: keyguard
    // enabled so the credential prompt can render.
    let lock_cmds: Vec<String> = if pin_cleared {
        vec![
            format!("settings put global {} 1", LOCK_PIN_CLEARED_MARKER),
            "settings put secure lockscreen.disabled 1".into(),
            "locksettings set-disabled true".into(),
        ]
    } else {
        vec![
            "settings put secure lockscreen.disabled 0".into(),
            "locksettings set-disabled false".into(),
        ]
    };
    let mut cmds: Vec<String> = vec![
        // WebView provider present + enabled + selected. Select
        // the AOSP provider first, then Google's: if Google's is
        // absent the second command fails and AOSP stays selected.
        "pm enable com.android.webview".into(),
        "pm enable com.google.android.webview".into(),
        // beta.168: Chrome is the WebView provider on some
        // images; enable it too and select it FIRST so it only
        // stays selected when both dedicated providers are
        // absent (Gmail flash-exits with no valid provider).
        "pm enable com.android.chrome".into(),
        "cmd webviewupdate set-webview-implementation com.android.chrome".into(),
        "cmd webviewupdate set-webview-implementation com.android.webview".into(),
        "cmd webviewupdate set-webview-implementation com.google.android.webview".into(),
        // Force HWUI GL renderer (skiagl) instead of Vulkan
        // (skiavk): host-GPU Vulkan in the emulator is a known
        // black-surface source for prompt/WebView activities.
        "setprop debug.hwui.renderer skiagl".into(),
        // Lock/keyguard commands appended below (marker-aware).
        // Lockscreen PIN ensured separately by the caller
        // (verify-first flow, beta.160): set-pin failure text
        // alone must never be read as "credential exists".
        // Google components enabled.
        "pm enable com.google.android.gms".into(),
        "pm enable com.google.android.gsf".into(),
        "pm enable com.android.vending".into(),
        // beta.169: Google app (Velvet) is ALWAYS disabled by
        // velvet_fix_commands. beta.168 re-enabled it when
        // Gmail was installed and the crashing Google app
        // brought back the repeated "Google keeps stopping"
        // dialog (user screenshots 2026-12-27) while Gmail
        // still flash-exited. Gmail does not need the Google
        // Search app; its real deps (WebView/Trichrome, GMS/
        // GSF, permissions) are fixed in gmail_repair_commands.
        // Restart the store so renderer/WebView changes apply.
        "am force-stop com.android.vending".into(),
        // beta.166: same for Settings — fingerprint enrollment
        // lives there, and debug.hwui.renderer is read once at
        // process start, so a Settings process started before
        // skiagl was set keeps rendering with Vulkan (black
        // secure pages). Force-stop makes the next Settings
        // start pick up skiagl; guest Vulkan is also disabled
        // at emulator launch (-feature -Vulkan).
        "am force-stop com.android.settings".into(),
    ];
    cmds.extend(lock_cmds);
    cmds
}

#[derive(Debug, PartialEq, Eq)]
pub enum PinOutcome {
    /// We just set the fallback PIN and verified it.
    SetByUs,
    /// PIN 1234 already was the credential (verified).
    AlreadyFallback,
    /// A different credential exists (lock_settings dump says
    /// so); untouched.
    Existing,
    /// Setting failed; carries raw guest output for evidence.
    Failed(String),
    /// beta.166: user clicked 关闭锁屏PIN; marker setting is
    /// on, so the fix must not re-set PIN 1234 on boot.
    ClearedByUser,
}

/// beta.160: `locksettings set-pin` failure text is NOT proof a
/// credential exists — beta.159 classified any failure mentioning
/// "credential"/"old" as Existing, but the user had never set a
/// lockscreen password, so PIN 1234 was never set and the Play
/// credential prompt had nothing to verify (black/stuck). Only a
/// successful `locksettings verify --old 1234` proves the
/// fallback PIN, and only the lock_settings dump proves some
/// other credential exists. Everything else is Failed(raw).
pub fn classify_pin_result(ok: bool, output: &str) -> PinOutcome {
    if ok {
        PinOutcome::SetByUs
    } else {
        PinOutcome::Failed(output.trim().to_string())
    }
}

/// Credential type from `dumpsys lock_settings`, when the dump
/// states one. None = dump did not say (never guess).
pub fn parse_credential_type(dumpsys_output: &str) -> Option<String> {
    for line in dumpsys_output.lines() {
        let t = line.trim();
        let lower = t.to_lowercase();
        for key in ["credentialtype", "credential type", "locktype", "password type"] {
            if lower.contains(key) {
                let v = t.rsplit(['=', ':']).next().unwrap_or("").trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// A dump type meaning "no credential" (none/swipe/unspecified).
pub fn credential_type_is_none(cred_type: &str) -> bool {
    let t = cred_type.to_lowercase();
    t.contains("none") || t.contains("swipe") || t.contains("unspecified") || t == "0" || t == "-1"
}

/// Commands tried, in order, to set the fallback PIN when
/// verify shows it is not already the credential. The empty-old
/// and clear variants cover images whose locksettings demands
/// an explicit old credential even when none is set; clear with
/// an empty old cannot remove a real user credential.
pub fn pin_set_attempt_commands() -> Vec<String> {
    vec![
        format!("locksettings set-pin {}", FALLBACK_LOCK_PIN),
        format!("locksettings set-pin --old '' {}", FALLBACK_LOCK_PIN),
        "locksettings clear --old ''".into(),
        format!("locksettings set-pin {}", FALLBACK_LOCK_PIN),
    ]
}

/// Chinese one-line summary of a fix run for the UI card/modal.
pub fn sign_in_fix_summary(pin: &PinOutcome, webview_selected: bool, velvet_official: bool) -> String {
    let pin_note = match pin {
        PinOutcome::SetByUs => format!(
            "原手机无锁屏密码，已设置并校验锁屏 PIN {}（录入指纹时确认用它；Play「Use password」要的是谷歌账号密码、不是锁屏 PIN）",
            FALLBACK_LOCK_PIN
        ),
        PinOutcome::AlreadyFallback => format!(
            "锁屏 PIN 已校验为 {}（录入指纹时确认用它；Play「Use password」要的是谷歌账号密码、不是锁屏 PIN）",
            FALLBACK_LOCK_PIN
        ),
        PinOutcome::Existing => {
            "手机已有你自己设的锁屏凭据，未改动（录入指纹时用它确认；Play「Use password」要的是谷歌账号密码）".into()
        }
        PinOutcome::ClearedByUser => {
            "锁屏 PIN 已按你的要求关闭（「关闭锁屏PIN」），开机修复不会再自动设置 PIN；Play 验证可能直接跳过，若仍弹验证请走「指纹验证」".into()
        }
        PinOutcome::Failed(raw) => format!(
            "锁屏 PIN {} 自动设置未成功（原始输出：{}）。请点「用模拟器窗口打开」，在手机「设置→安全→屏幕锁定」手动设 PIN {}，再回 Play 点 Use password",
            FALLBACK_LOCK_PIN,
            if raw.is_empty() { "无输出" } else { raw.as_str() },
            FALLBACK_LOCK_PIN
        ),
    };
    let webview_note = if webview_selected {
        "WebView 已启用并选定"
    } else {
        "WebView 选定未确认（见诊断）"
    };
    // beta.171: Velvet stays enabled only when the official-
    // signed overlay is hash-verified in place; otherwise it
    // stays disabled (beta.169: beta.168 re-enable of the
    // debug-signed copy brought back "Google keeps stopping").
    let velvet_note = if velvet_official {
        "Google 应用已是官方签名覆盖版，保持启用"
    } else {
        "已禁用会崩溃的 Google 应用（消除「Google keeps stopping」弹窗；换官方签名版请点「Gmail/Google 应用修复」）"
    };
    format!(
        "Play 登录黑屏修复已应用：{}，渲染已切 GL（skiagl，避开 Vulkan 黑屏），锁屏确认已启用，{}；{}。",
        webview_note, velvet_note, pin_note
    )
}

/// GPU hint for diagnostics: host acceleration is the remaining
/// suspect if the prompt still renders black.
pub fn gpu_hint(gpu_mode: &str) -> String {
    // beta.166: software rendering was already tried on the
    // real device (2026-12-25) and secure pages were still
    // black in mirroring (FLAG_SECURE), so it is no longer
    // suggested as the fix. Guest Vulkan is now disabled at
    // launch (-feature -Vulkan, stop+start to take effect)
    // while host GL acceleration stays on.
    match gpu_mode {
        "software" => "GPU 模式：软件渲染（swiftshader，较慢）。beta.166 起启动已禁用客机 Vulkan（-feature -Vulkan），可把 GPU 改回「主机加速」后停止再启动，速度更快且安全页走 GL 渲染；投屏里安全页仍黑是 FLAG_SECURE 规则，指纹录入已改为自动完成、无需看见页面。".into(),
        _ => "GPU 模式：主机加速（GL），beta.166 起启动禁用客机 Vulkan（-feature -Vulkan，停止再启动后生效），安全页不再走 Vulkan 黑屏路径。投屏里安全页仍可能黑（FLAG_SECURE 规则），指纹录入已改为自动完成、无需看见页面。".into(),
    }
}

/// Current focus / top resumed activity from `dumpsys window
/// windows` or `dumpsys activity activities` output — tells
/// whether the black screen is BiometricPrompt/Keyguard, GMS
/// sign-in, or the store itself.
pub fn parse_focus_activity(dumpsys_output: &str) -> Option<String> {
    for line in dumpsys_output.lines() {
        let t = line.trim();
        for key in ["mCurrentFocus=", "mFocusedApp=", "topResumedActivity="] {
            if let Some(rest) = t.split(key).nth(1) {
                let v = rest.trim().trim_end_matches('}').trim();
                if !v.is_empty() && v != "null" {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// Keep only sign-in-relevant logcat lines (GMS/WebView/Chromium/
/// biometric/keyguard/crash), tail-capped for the UI card.
pub fn filter_sign_in_logcat(logcat: &str, max_lines: usize) -> String {
    const KEYS: [&str; 18] = [
        "biometric", "keyguard", "confirmdevicecredential", "webview",
        "chromium", "androidruntime", "fatal", "com.google.android.gms",
        "com.android.vending", "credential", "vulkan", "egl",
        "sheetuibuilder", "invalid_argument", "authenticator",
        "com.google.android.gm", "gmail", "googlequicksearchbox",
    ];
    let kept: Vec<&str> = logcat
        .lines()
        .filter(|l| {
            let lower = l.to_lowercase();
            KEYS.iter().any(|k| lower.contains(k))
        })
        .collect();
    let from = kept.len().saturating_sub(max_lines);
    kept[from..].join("\n")
}

/// WindowManager.LayoutParams.FLAG_SECURE (0x2000): the window is
/// excluded from screenshots / screen recording / mirroring on
/// non-secure displays, so scrcpy-style mirroring renders it
/// black while the emulator's own window shows it normally.
/// beta.160: the Play "Use password" device-credential prompt
/// (BiometricPrompt / ConfirmDeviceCredential / keyguard bouncer)
/// is such a secure window — that is why beta.159's WebView/
/// renderer/keyguard fixes did not change the black mirror. There
/// is no adb/scrcpy setting that lifts FLAG_SECURE; the working
/// routes are (a) type the PIN blind — input still reaches the
/// secure window — or (b) use the emulator's own window, whose
/// display output does not apply the flag.
pub const FLAG_SECURE: u32 = 0x2000;

/// Parse the focused window's flags from full `dumpsys window
/// windows` output and report whether FLAG_SECURE is set.
/// Returns None when the focus/flags cannot be found (older/newer
/// dump formats), never a guessed verdict.
pub fn parse_focused_window_secure(dumpsys_output: &str) -> Option<bool> {
    let focus = parse_focus_activity(dumpsys_output)?;
    // Focus looks like Window{hash u0 pkg/Activity}; match window
    // blocks by the activity component after the hash/user part.
    let component = focus.rsplit(' ').next().unwrap_or("").trim();
    if component.is_empty() {
        return None;
    }
    let mut in_focus_block = false;
    for line in dumpsys_output.lines() {
        let t = line.trim();
        if t.starts_with("Window #") {
            in_focus_block = t.contains(component);
            continue;
        }
        if !in_focus_block {
            continue;
        }
        // mAttrs={... fl=0x...} (Android 12+) or flags=0x...
        for key in ["fl=0x", "flags=0x"] {
            if let Some(rest) = t.split(key).nth(1) {
                let hex: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_hexdigit())
                    .collect();
                if let Ok(flags) = u32::from_str_radix(&hex, 16) {
                    return Some(flags & FLAG_SECURE != 0);
                }
            }
        }
    }
    None
}

/// Is this focus/top activity the device-credential confirmation
/// (the black secure window after Play "Use password")?
pub fn is_credential_focus(focus: &str) -> bool {
    let f = focus.to_lowercase();
    f.contains("biometricprompt")
        || f.contains("confirmdevicecredential")
        || f.contains("keyguard")
        || f.contains("bouncer")
        || f.contains("credential")
}

/// beta.164: may the explicit "黑屏自动输入 PIN" click type the
/// PIN? Always yes. Focus detection blocked this button three
/// releases in a row on the exact black page it exists for:
/// beta.162 焦点：未知 (secure window reports mCurrentFocus=null),
/// beta.163 the top activity was Play's own billing acquire
/// activity (com.android.vending/...billing.acquire...) — neither
/// a named credential window nor FLAG_SECURE. The button is only
/// ever pressed by the user looking at the black screen, so the
/// explicit click IS the consent; focus is now only recorded in
/// the success note, never a gate. The one remaining safety gate
/// is unchanged: the PIN is only typed after `locksettings
/// verify` proves 1234 is the current credential, so a user's
/// own different PIN is never guessed at.
pub fn pin_entry_allowed(_focus: &str, _focused_secure: Option<bool>) -> bool {
    true
}

/// Verify-then-type commands for the fallback PIN. The PIN is
/// only typed after `locksettings verify` proves 1234 is the
/// phone's current credential, so a user's own different PIN is
/// never guessed at (wrong attempts can trigger lockout timers).
pub fn pin_verify_command() -> String {
    format!("locksettings verify --old {}", FALLBACK_LOCK_PIN)
}

/// beta.165 (2026-12-26 user diagnostic log): the black screen
/// is NOT always a FLAG_SECURE credential prompt. In that log
/// topResumedActivity was Play's transparent
/// SheetUiBuilderHostActivity, the window list had NO
/// BiometricPrompt/ConfirmDeviceCredential/keyguard window at
/// all (InputMethod present, mCurrentFocus empty,
/// locksettings disabled=false, SeparateChallenge true, PIN
/// 1234 verified, GMS Auth INVALID_ARGUMENT credential-header
/// errors) — the credential prompt never launched and the
/// transparent sheet sat over a black mirror. Typing a PIN
/// into that is typing into nothing; it needs recovery, not
/// blind input.
pub fn is_stuck_sheet_focus(focus: &str) -> bool {
    focus.to_lowercase().contains("sheetuibuilderhostactivity")
}

pub fn credential_window_present(windows_dump: &str) -> bool {
    let d = windows_dump.to_lowercase();
    d.contains("biometricprompt")
        || d.contains("confirmdevicecredential")
        || d.contains("bouncer")
}

pub fn prompt_not_launched(focus: &str, windows_dump: &str) -> bool {
    is_stuck_sheet_focus(focus) && !credential_window_present(windows_dump)
}

/// Recovery for a prompt that never launched: dismiss the
/// stuck transparent sheet, restart Play and clear its cache
/// (cache only — account/app data untouched), so the next
/// "Use password" tap re-runs the purchase-verification flow
/// from a clean sheet. The caller additionally re-registers
/// the lock PIN (clear --old 1234 only after verify proves
/// 1234 current, then the ensure-PIN flow sets it again) so
/// BiometricPrompt DEVICE_CREDENTIAL has a fresh credential
/// to launch against. If it still blacks out, the emulator
/// window / software-render restart is the fallback (the log
/// also showed ~500ms EGL frames on host GPU).
pub fn stuck_sheet_recovery_commands() -> Vec<String> {
    vec![
        "input keyevent 4".into(), // KEYCODE_BACK: dismiss stuck sheet
        "am force-stop com.android.vending".into(),
        "pm clear --cache-only com.android.vending".into(),
    ]
}

pub fn pin_reregister_clear_command() -> String {
    format!("locksettings clear --old {}", FALLBACK_LOCK_PIN)
}

/// beta.165 (user update 2026-12-26): the emulator's own
/// window is ALSO black and exiting verification drops to the
/// launcher — the biometric/password activity itself renders
/// black (GPU/WebView/credential-manager), not just the
/// mirror. Simplest bypass the user chose: remove the
/// lockscreen credential entirely so Play purchase
/// verification has no password to ask for. Attempts, in
/// order: clear with the fallback PIN only when verify proved
/// it current (never guess a user's own PIN — wrong attempts
/// throttle), then root clear variants (Magisk su) which can
/// remove a credential without knowing it on these images.
pub fn clear_credential_commands(verified_fallback: bool) -> Vec<String> {
    let mut cmds = Vec::new();
    if verified_fallback {
        cmds.push(format!("locksettings clear --old {}", FALLBACK_LOCK_PIN));
        cmds.push(format!(
            "su -c 'locksettings clear --old {}'",
            FALLBACK_LOCK_PIN
        ));
    }
    cmds.push("su -c 'locksettings clear'".into());
    cmds.push("su -c \"locksettings clear --old ''\"".into());
    cmds
}

/// After a successful clear: disable the lockscreen, restart
/// Play with a clean cache and relaunch it to its main
/// activity (exiting the black verification dropped the user
/// to the launcher, unable to reach Play settings/avatar).
/// Guest marker set by 关闭锁屏PIN (beta.166): while on, the
/// boot sign-in fix must not re-set PIN 1234 or re-enable the
/// lockscreen, or clearing the PIN would undo itself at the
/// next stop/start. Stored in guest settings (survives
/// reboot, no data wipe). Fingerprint enrollment clears it.
pub const LOCK_PIN_CLEARED_MARKER: &str = "laiyu_lock_pin_cleared";

pub fn after_clear_credential_commands() -> Vec<String> {
    vec![
        format!("settings put global {} 1", LOCK_PIN_CLEARED_MARKER),
        "locksettings set-disabled true".into(),
        "settings put secure lockscreen.disabled 1".into(),
        "am force-stop com.android.vending".into(),
        "pm clear --cache-only com.android.vending".into(),
        "am start -n com.android.vending/com.android.vending.AssetBrowserActivity".into(),
    ]
}

/// Is the lock credential gone? True only on positive
/// evidence: credentialType none/swipe in the dump, or
/// verify of the fallback PIN no longer succeeds AND the
/// dump shows no synthetic-password credential. Never guess.
pub fn credential_cleared(lock_settings_dump: &str, fallback_verify_ok: bool) -> bool {
    if fallback_verify_ok {
        return false;
    }
    match parse_credential_type(lock_settings_dump) {
        Some(t) => credential_type_is_none(&t),
        None => {
            !lock_settings_dump.contains("synthetic_password_")
                && !lock_settings_dump.contains(".spblob")
        }
    }
}

/// beta.165: wake + dismiss keyguard before PIN entry. The
/// black FLAG_SECURE page can sit behind a sleeping display /
/// keyguard bouncer where injected text never lands; WAKEUP
/// (224) + wm dismiss-keyguard bring the credential prompt to
/// the front. Dismissing the keyguard does not cancel Play's
/// BiometricPrompt; with a secure lock it shows the bouncer,
/// which is exactly where the PIN digits must go.
pub fn pin_wake_commands() -> Vec<String> {
    vec![
        "input keyevent 224".into(), // KEYCODE_WAKEUP
        "wm dismiss-keyguard".into(),
    ]
}

/// beta.165: type the PIN as individual digit keyevents
/// (1=8, 2=9, 3=10, 4=11, 0=7) + ENTER (66), with delays
/// between keys in the caller. `input text 1234` (beta.160-164)
/// injects via the IME/text path, which the secure credential
/// window / PIN pad can ignore — the black screen stayed.
/// Hardware-style keyevents reach FLAG_SECURE windows.
pub fn pin_entry_commands() -> Vec<String> {
    let mut cmds: Vec<String> = FALLBACK_LOCK_PIN
        .chars()
        .filter_map(|c| c.to_digit(10))
        .map(|d| format!("input keyevent {}", 7 + d))
        .collect();
    cmds.push("input keyevent 66".into()); // KEYCODE_ENTER
    cmds
}

/// Fallback if digit keyevents fail: the old text injection.
pub fn pin_entry_fallback_commands() -> Vec<String> {
    vec![
        format!("input text {}", FALLBACK_LOCK_PIN),
        "input keyevent 66".into(), // KEYCODE_ENTER
    ]
}

/// beta.165: diagnostics dialog shows a short summary only
/// (key findings + next step + log path). The full scene dump
/// (dumpsys/logcat/artd lines) goes ONLY to
/// play-signin-diagnostics.log — beta.164 dumped it all into
/// the modal (2026-12-26 screenshot). Pure, unit-tested:
/// output is bounded no matter how long the inputs are.
pub fn diagnostics_summary(
    focus: &str,
    focused_secure: Option<bool>,
    prompt_not_launched: bool,
    fix_summary: &str,
    log_path: &str,
) -> String {
    let focus_line = if focus.trim().is_empty() {
        "焦点：未知（安全窗口常见）".to_string()
    } else {
        let f: String = focus.trim().chars().take(120).collect();
        format!("焦点：{}", f)
    };
    let secure_line = match focused_secure {
        Some(true) => "安全窗口：是（FLAG_SECURE，投屏黑屏是 Android 规则，页面本身正常）",
        Some(false) => "安全窗口：否（若投屏仍黑屏，不是安全窗口原因，请发诊断日志）",
        None => "安全窗口：未知（未能解析，见诊断日志）",
    };
    let fix: String = fix_summary.trim().chars().take(300).collect();
    let prompt_line = if prompt_not_launched {
        "\n密码窗：未拉起（透明 Sheet 卡住、无密码确认窗，不是 FLAG_SECURE；已关卡住页面、清 Play 缓存并重注册锁屏 PIN，请重新打开 Play 点 Use password）"
    } else {
        ""
    };
    format!(
        "Play 登录诊断完成（摘要，完整日志见文件）。\n{}\n{}{}\n修复：{}\n下一步：点「指纹验证」录入/使用模拟器指纹（Play 选 Use biometrics）；Use password 要的是谷歌账号密码，可点「用模拟器窗口打开」输入。\n诊断日志：{}",
        focus_line, secure_line, prompt_line, fix, log_path
    )
}

pub fn classify_pin_verify(ok: bool, output: &str) -> bool {
    ok && output.to_lowercase().contains("verified")
}

/// User guidance for the secure-window black mirror (beta.160).
pub fn secure_window_guidance() -> String {
    // beta.166: fingerprint enrollment Settings is itself a
    // secure window (status bar visible, content black in
    // mirroring — user screenshot 2026-12-26), and software
    // rendering was already black too, so neither mirroring
    // nor swiftshader can show it. Enrollment is now driven
    // automatically via uiautomator (not blocked by
    // FLAG_SECURE) + emu finger touches; the user does not
    // need to see the page. Guest Vulkan is disabled at
    // launch so secure pages render via GL in the emulator
    // window as well.
    "黑屏说明（beta.166）：Play「Use password」要输入的是谷歌账号密码，不是锁屏 PIN，旧版自动输入 PIN 的前提错了、按钮已移除。指纹录入页本身是 Android 安全窗口，投屏里只显示状态栏+黑屏是系统规则（软件渲染也一样黑，已实测），不是手机卡死。beta.166 起点「指纹验证」会自动完成录入（自动确认 PIN 1234、点同意、注入指纹触摸），全程不用看见录入页；录入完成后回 Play 选「Use biometrics」，出现指纹提示时再点「指纹验证」完成。启动时已禁用客机 Vulkan（停止再启动后生效），模拟器窗口里安全页走 GL 渲染。".to_string()
}

/// beta.165 fingerprint route. Emulator fingerprint sensor:
/// AVD config hw.fingerprint=yes (enabled at preflight, takes
/// effect on that start) + fingerprint HAL in google_apis
/// images; authentication/enrollment touches are injected
/// with `adb emu finger touch <id>` / `finger remove`.
pub fn fingerprint_sensor_present(dumpsys_fingerprint: &str) -> bool {
    let d = dumpsys_fingerprint.to_lowercase();
    if d.trim().is_empty()
        || d.contains("no fingerprint")
        || d.contains("not available")
        || d.contains("hardware not present")
        || d.contains("can't find service")
        || d.contains("cannot find service")
    {
        return false;
    }
    d.contains("fingerprint")
}

pub fn fingerprint_enrolled(dumpsys_fingerprint: &str) -> bool {
    for line in dumpsys_fingerprint.lines() {
        let l = line.to_lowercase();
        if l.contains("fingerprint{") {
            return true;
        }
        if l.contains("enrolled") {
            // "enrolledFingerprints: [...]" / "count: 1" shapes;
            // any digit >=1 on an enrolled line counts, 0 does not.
            if l.chars().any(|c| ('1'..='9').contains(&c)) {
                return true;
            }
        }
    }
    false
}

/// Settings intents to open fingerprint enrollment, in order.
pub fn fingerprint_enroll_intents() -> Vec<String> {
    vec![
        "am start -a android.settings.FINGERPRINT_ENROLL".into(),
        "am start -a android.settings.BIOMETRIC_ENROLL".into(),
        "am start -a android.settings.SECURITY_SETTINGS".into(),
    ]
}

// ── beta.166 automatic fingerprint enrollment ──
//
// The enrollment wizard (confirm PIN -> consent -> touch
// sensor) is a FLAG_SECURE window: mirroring shows only the
// status bar on black (user screenshot 2026-12-26), and
// software rendering was already black too (2026-12-25), so
// asking the user to walk the wizard by eye cannot work.
// `uiautomator dump` is NOT blocked by FLAG_SECURE, so the
// wizard is driven blind: dump the hierarchy, tap the
// labelled buttons, enter the verified fallback PIN, and
// inject `emu finger touch` pairs on the touch-sensor page.
// Pure parsing/decision helpers below; main.rs orchestrates.

#[derive(Debug, Clone, PartialEq)]
pub struct UiNode {
    pub text: String,
    pub desc: String,
    pub resource_id: String,
    pub clickable: bool,
    /// Center of bounds="[x1,y1][x2,y2]"; (0,0) when absent.
    pub center: (i32, i32),
}

fn xml_attr(node: &str, name: &str) -> String {
    let key = format!("{}=\"", name);
    match node.find(&key) {
        Some(i) => {
            let rest = &node[i + key.len()..];
            match rest.find('"') {
                Some(j) => rest[..j]
                    .replace("&quot;", "\"")
                    .replace("&amp;", "&")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">"),
                None => String::new(),
            }
        }
        None => String::new(),
    }
}

fn parse_bounds_center(bounds: &str) -> (i32, i32) {
    let nums: Vec<i32> = bounds
        .split(|c: char| !c.is_ascii_digit() && c != '-')
        .filter(|t| !t.is_empty())
        .filter_map(|t| t.parse::<i32>().ok())
        .collect();
    if nums.len() >= 4 {
        ((nums[0] + nums[2]) / 2, (nums[1] + nums[3]) / 2)
    } else {
        (0, 0)
    }
}

/// Parse `uiautomator dump` XML into nodes (no XML dependency;
/// attribute order in the dump is stable enough for this).
pub fn parse_uiautomator_nodes(xml: &str) -> Vec<UiNode> {
    let mut out = Vec::new();
    for chunk in xml.split("<node ").skip(1) {
        let node = match chunk.find('>') {
            Some(i) => &chunk[..i],
            None => chunk,
        };
        out.push(UiNode {
            text: xml_attr(node, "text"),
            desc: xml_attr(node, "content-desc"),
            resource_id: xml_attr(node, "resource-id"),
            clickable: xml_attr(node, "clickable") == "true",
            center: parse_bounds_center(&xml_attr(node, "bounds")),
        });
    }
    out
}

/// One-line summary of visible labels, for honest failure
/// messages (the user cannot see the secure page, but its
/// labels tell us exactly where automation stopped).
pub fn screen_text_summary(nodes: &[UiNode]) -> String {
    let mut labels: Vec<String> = Vec::new();
    for n in nodes {
        for label in [&n.text, &n.desc] {
            let t = label.trim();
            if !t.is_empty() && !labels.iter().any(|l| l == t) {
                labels.push(t.to_string());
            }
        }
    }
    let joined = labels.join(" / ");
    if joined.chars().count() > 300 {
        format!("{}…", joined.chars().take(300).collect::<String>())
    } else {
        joined
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum EnrollAction {
    /// Tap a labelled button at (x, y).
    Tap(i32, i32, String),
    /// Credential-confirm page: enter the verified PIN.
    EnterPin,
    /// Touch-sensor page: inject emu finger touch pairs.
    FingerTouch,
    /// Enrollment finished page.
    Done,
    /// Nothing actionable yet; wait and dump again.
    Wait,
}

fn find_label<'a>(nodes: &'a [UiNode], labels: &[&str]) -> Option<&'a UiNode> {
    // Prefer clickable exact-label matches, then any exact,
    // then clickable contains. Titles must not be tapped.
    for want_clickable in [true, false] {
        for n in nodes {
            if want_clickable && !n.clickable {
                continue;
            }
            if n.center == (0, 0) {
                continue;
            }
            for label in [&n.text, &n.desc] {
                let t = label.trim().to_lowercase();
                if labels.iter().any(|l| t == *l) {
                    return Some(n);
                }
            }
        }
    }
    for n in nodes {
        if !n.clickable || n.center == (0, 0) {
            continue;
        }
        for label in [&n.text, &n.desc] {
            let t = label.trim().to_lowercase();
            if labels.iter().any(|l| t.contains(l)) {
                return Some(n);
            }
        }
    }
    None
}

/// Decide the next enrollment step from one hierarchy dump.
/// `pin_attempts` caps PIN re-entry; `more_tapped` walks the
/// consent screen (More -> I agree) exactly once.
pub fn decide_enroll_action(
    nodes: &[UiNode],
    pin_attempts: u32,
    more_tapped: bool,
) -> EnrollAction {
    let all = screen_text_summary(nodes).to_lowercase();
    let ids = nodes
        .iter()
        .map(|n| n.resource_id.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    if all.contains("fingerprint added")
        || all.contains("指纹已添加")
        || all.contains("enrollment complete")
        || all.contains("录入完成")
    {
        return EnrollAction::Done;
    }
    if all.contains("touch the sensor")
        || all.contains("place your finger")
        || all.contains("lift your finger")
        || all.contains("touch and hold")
        || all.contains("lift, then touch")
        || all.contains("move your finger")
        || all.contains("find the sensor")
        || all.contains("触摸并按住")
        || all.contains("触摸传感器")
        || all.contains("将手指")
        || all.contains("手指放在")
        || all.contains("放在传感器")
    {
        return EnrollAction::FingerTouch;
    }
    let pin_page = all.contains("enter your pin")
        || all.contains("enter pin")
        || all.contains("confirm your pin")
        || all.contains("confirm pin")
        || all.contains("re-enter your pin")
        || all.contains("输入 pin")
        || all.contains("输入您的 pin")
        || all.contains("enter your password")
        || all.contains("输入密码")
        || ids.contains("pin_entry")
        || ids.contains("pinentry")
        || ids.contains("password_entry");
    if pin_page {
        if pin_attempts < 2 {
            return EnrollAction::EnterPin;
        }
        return EnrollAction::Wait;
    }
    if let Some(n) = find_label(nodes, &["i agree", "agree", "我同意", "同意"]) {
        return EnrollAction::Tap(n.center.0, n.center.1, "同意".into());
    }
    if !more_tapped {
        if let Some(n) = find_label(nodes, &["more", "更多"]) {
            return EnrollAction::Tap(n.center.0, n.center.1, "更多".into());
        }
    }
    if let Some(n) = find_label(
        nodes,
        &["next", "start", "continue", "get started", "下一步", "继续", "开始"],
    ) {
        return EnrollAction::Tap(n.center.0, n.center.1, "下一步".into());
    }
    if let Some(n) = find_label(
        nodes,
        &["fingerprint unlock", "use fingerprint", "指纹解锁", "使用指纹"],
    ) {
        return EnrollAction::Tap(n.center.0, n.center.1, "指纹解锁".into());
    }
    if let Some(n) = find_label(nodes, &["done", "完成", "ok", "确定"]) {
        return EnrollAction::Tap(n.center.0, n.center.1, "完成".into());
    }
    EnrollAction::Wait
}

/// Tap target for a keypad digit / enter key on the PIN page,
/// when the dump exposes them; caller falls back to keyevents.
pub fn keypad_tap(nodes: &[UiNode], label: &str) -> Option<(i32, i32)> {
    find_label(nodes, &[label]).map(|n| n.center)
}

// ── Gmail flash-exit repair (beta.168) ──
//
// User report 2026-12-27: Gmail opens then immediately exits
// (Android 15 phone, SOCKS5 proxy configured, Play installed
// via the five-file Magisk delta). Likely causes on this
// setup, in order: (1) no valid/enabled WebView provider
// selected (delta ships no WebView; Gmail renders mail in
// WebView and dies without one); (2) Google app (Velvet)
// disabled by the beta.159 boot fix — Gmail/account flows
// can depend on it; (3) stale Gmail/GMS caches after the
// Play delta / identity change; (4) GMS/GSF/vending disabled
// or version-skewed. The repair enables + selects a WebView
// provider (Chrome as fallback), beta.169 disables the crashing Google app, clears Gmail cache only (never app data,
// so the signed-in account survives), relaunches Gmail and
// verifies it actually resumed; a second stage clears
// GMS/GSF/vending caches and retries. Everything is captured
// to gmail-diagnostics.log so a recurrence is evidence.

pub const GMAIL_PACKAGE: &str = "com.google.android.gm";
pub const GOOGLE_APP_PACKAGE: &str = "com.google.android.googlequicksearchbox";

/// beta.169: Google app (Velvet) handling — ALWAYS disabled,
/// regardless of Gmail. Evidence: beta.159 disabling it killed
/// the boot "Google stopping" popup; beta.168 re-enabling it
/// when Gmail was present brought the repeated dialog back
/// (even over Play verification) and Gmail still flash-exited
/// (user screenshots 2026-12-27, Delta_Station API35). The
/// Google Search app crashes on this image/identity; Gmail
/// (com.google.android.gm) has no dependency on it — its deps
/// are a valid WebView provider (+Trichrome library), GMS/GSF
/// account services, and runtime permissions, all handled in
/// gmail_repair_commands without touching Velvet.
///
/// beta.171: `velvet_official` = the official-signed Velvet
/// overlay is hash-verified at the system path. Only then is
/// Velvet enabled; in every other state it stays disabled so
/// the "Google keeps stopping" dialog cannot return.
pub fn velvet_fix_commands(velvet_official: bool) -> Vec<String> {
    if velvet_official {
        vec![format!("pm enable {}", GOOGLE_APP_PACKAGE)]
    } else {
        vec![
            format!("am force-stop {}", GOOGLE_APP_PACKAGE),
            format!("pm disable {}", GOOGLE_APP_PACKAGE),
        ]
    }
}

/// First-stage Gmail repair guest commands (cache-only clears;
/// account/app data is never touched). beta.169: disables the
/// crashing Google app instead of enabling it, enables the
/// Trichrome library that Google WebView/Chrome share (a
/// disabled/mismatched Trichrome kills WebView consumers like
/// Gmail), grants Gmail runtime permissions, and never clears
/// Play/GMS data or cache (that re-triggered Play purchase
/// verification in beta.168 stage 2).
pub fn gmail_repair_commands(velvet_official: bool) -> Vec<String> {
    let mut cmds: Vec<String> = velvet_fix_commands(velvet_official);
    cmds.extend([

        format!("pm enable {}", GMAIL_PACKAGE),
        "pm enable com.google.android.gms".into(),
        "pm enable com.google.android.gsf".into(),
        "pm enable com.android.vending".into(),
        "pm enable com.android.webview".into(),
        "pm enable com.google.android.webview".into(),
        "pm enable com.google.android.trichrome".into(),
        "pm enable com.android.chrome".into(),
        // Last successful selection wins: Google WebView >
        // AOSP WebView > Chrome fallback.
        "cmd webviewupdate set-webview-implementation com.android.chrome".into(),
        "cmd webviewupdate set-webview-implementation com.android.webview".into(),
        "cmd webviewupdate set-webview-implementation com.google.android.webview".into(),
        "setprop debug.hwui.renderer skiagl".into(),
        // Runtime permissions Gmail expects; a denied/missing
        // grant must not be the crash. Harmless if already set
        // or not declared by this Gmail build.
        format!("pm grant {} android.permission.POST_NOTIFICATIONS", GMAIL_PACKAGE),
        format!("pm grant {} android.permission.READ_CONTACTS", GMAIL_PACKAGE),
        format!("pm grant {} android.permission.GET_ACCOUNTS", GMAIL_PACKAGE),
        format!("pm clear --cache-only {}", GMAIL_PACKAGE),
        format!("am force-stop {}", GMAIL_PACKAGE),
    ]);
    cmds
}

/// Second stage when Gmail still does not resume. beta.169:
/// NO Play/GMS/GSF cache clears — beta.168 stage 2 cleared
/// vending/gms/gsf caches and the Play "Verify your
/// purchases instantly" page came back. Retry is Gmail-only:
/// cache clear + force-stop for a clean relaunch, Google app
/// kept disabled.
pub fn gmail_second_stage_commands(velvet_official: bool) -> Vec<String> {
    let mut cmds: Vec<String> = velvet_fix_commands(velvet_official);
    cmds.push(format!("pm clear --cache-only {}", GMAIL_PACKAGE));
    cmds.push(format!("am force-stop {}", GMAIL_PACKAGE));
    cmds
}

/// beta.169 lock guard for Gmail repair / boot fix when the
/// user cleared the lock PIN (marker=1): re-assert marker +
/// lockscreen disabled. Caller clears a verified fallback PIN
/// separately (only after locksettings verify proves 1234).
/// Never clears Play cache/data, never relaunches Play.
pub fn lock_cleared_guard_commands() -> Vec<String> {
    vec![
        format!("settings put global {} 1", LOCK_PIN_CLEARED_MARKER),
        "locksettings set-disabled true".into(),
        "settings put secure lockscreen.disabled 1".into(),
    ]
}

/// One-line human conclusion from Gmail crash logcat (bounded).
/// Classifies the first FATAL/AndroidRuntime block for
/// com.google.android.gm; unknown keeps the exception line.
pub fn classify_gmail_crash(logcat: &str) -> String {
    let lower = logcat.to_lowercase();
    // beta.170 root cause: system PrebuiltGmail is debug-signed
    // and GMS rejects it; no cache/WebView fix can cure that.
    if lower.contains("debug cert") && lower.contains("reject") {
        return "结论：系统版 Gmail 是 debug 签名被 Play 服务拒绝（debug cert rejected），已用官方签名版同路径覆盖系统版（Magisk 模块），见诊断日志".into();
    }
    let has_gm_fatal = lower.contains("fatal")
        && (lower.contains("com.google.android.gm") || lower.contains("gmail"));
    if !has_gm_fatal && !lower.contains("no webview") {
        return "未抓到 Gmail FATAL 崩溃（可能已恢复，或崩溃在抓取窗口外）".into();
    }
    let pick = |keys: &[&str], msg: &str| -> Option<String> {
        if keys.iter().any(|k| lower.contains(k)) {
            Some(msg.to_string())
        } else {
            None
        }
    };
    if let Some(m) = pick(
        &["no webview installed", "webviewupdate", "failed to load webview", "trichrome"],
        "结论：WebView/Trichrome 提供者无效或版本不匹配导致 Gmail 崩溃（已启用并重选 WebView，见诊断日志版本对照）",
    ) { return m; }
    if let Some(m) = pick(
        &["unsatisfiedlinkerror", "dlopen failed", "native library"],
        "结论：Gmail 原生库加载失败（ABI/库缺失），见诊断日志 FATAL 行",
    ) { return m; }
    if let Some(m) = pick(
        &["classnotfoundexception", "noclassdeffounderror"],
        "结论：Gmail 缺类（组件/GMS 版本不匹配），见诊断日志 FATAL 行",
    ) { return m; }
    if let Some(m) = pick(
        &["securityexception", "permission denial", "not allowed to"],
        "结论：Gmail 权限被拒导致崩溃（已补授通知/联系人/账号权限），见诊断日志",
    ) { return m; }
    if let Some(m) = pick(
        &["google play services", "gmscore", "com.google.android.gms"],
        "结论：崩溃与 Play 服务（GMS）相关（版本/状态），未清 GMS 数据以免重弹 Play 验证，见诊断日志版本对照",
    ) { return m; }
    if let Some(m) = pick(
        &["vulkan", "egl", "skiavk", "hwui"],
        "结论：崩溃与图形渲染（Vulkan/EGL）相关，已切 skiagl 且启动禁用客机 Vulkan，见诊断日志",
    ) { return m; }
    // Unknown: first exception-ish line mentioning gm.
    for line in logcat.lines() {
        let l = line.to_lowercase();
        if (l.contains("exception") || l.contains("error")) && l.contains("com.google.android.gm") {
            let t: String = line.trim().chars().take(160).collect();
            return format!("结论：Gmail FATAL 崩溃（类型未分类）：{}", t);
        }
    }
    "结论：抓到 Gmail FATAL 崩溃但未能分类，见诊断日志 FATAL 段".into()
}

pub fn gmail_launch_command() -> String {
    format!("monkey -p {} -c android.intent.category.LAUNCHER 1", GMAIL_PACKAGE)
}

/// beta.171: launch the Google app (Velvet) for verification.
pub fn velvet_launch_command() -> String {
    format!("monkey -p {} -c android.intent.category.LAUNCHER 1", GOOGLE_APP_PACKAGE)
}

/// versionName from `dumpsys package <pkg>` output.
pub fn parse_package_version(dumpsys_output: &str) -> Option<String> {
    for line in dumpsys_output.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("versionName=") {
            let v = rest.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Current WebView provider package from `dumpsys
/// webviewupdate` ("Current WebView package (name, version):
/// (com.google.android.webview, 124...)"). None = not stated.
pub fn parse_current_webview(dumpsys_output: &str) -> Option<String> {
    for line in dumpsys_output.lines() {
        if line.contains("Current WebView package") {
            for pkg in [
                "com.google.android.webview",
                "com.android.webview",
                "com.android.chrome",
            ] {
                if line.contains(pkg) {
                    return Some(pkg.to_string());
                }
            }
            return None;
        }
    }
    None
}

/// Did Gmail actually come up after launch? Resumed activity
/// is proof; a live pid alone is weaker (background sync).
#[derive(Debug, PartialEq, Eq)]
pub enum GmailLaunch {
    Resumed,
    AliveNotResumed,
    NotRunning,
}

pub fn gmail_launch_verdict(top_activity: &str, pidof_output: &str) -> GmailLaunch {
    package_launch_verdict(top_activity, pidof_output, GMAIL_PACKAGE)
}

/// beta.171: same verdict for any package (Velvet check).
pub fn package_launch_verdict(top_activity: &str, pidof_output: &str, package: &str) -> GmailLaunch {
    if top_activity.contains(package) {
        return GmailLaunch::Resumed;
    }
    if pidof_output.trim().chars().any(|c| c.is_ascii_digit()) {
        return GmailLaunch::AliveNotResumed;
    }
    GmailLaunch::NotRunning
}

/// First crash-relevant excerpt from logcat for the summary:
/// FATAL/AndroidRuntime lines mentioning Gmail or WebView.
pub fn extract_crash_excerpt(logcat: &str, max_lines: usize) -> String {
    let kept: Vec<&str> = logcat
        .lines()
        .filter(|l| {
            let lower = l.to_lowercase();
            (lower.contains("fatal") || lower.contains("androidruntime")
                || lower.contains("no webview") || lower.contains("webview"))
                && (lower.contains("com.google.android.gm")
                    || lower.contains("gmail")
                    || lower.contains("webview")
                    || lower.contains("fatal"))
        })
        .collect();
    let from = kept.len().saturating_sub(max_lines);
    kept[from..].join("\n")
}

/// Bounded Chinese summary for the Gmail repair modal.
pub fn gmail_summary(
    installed: bool,
    version: Option<&str>,
    webview: Option<&str>,
    launch: &GmailLaunch,
    second_stage: bool,
    crash_excerpt: &str,
    conclusion: &str,
    log_path: &str,
    system_note: &str,
    velvet_official: bool,
) -> String {
    if !installed {
        return format!(
            "这台手机还没装 Gmail（未检测到 {}）。请先在 Play 商店安装 Gmail，再打开；若装后闪退，点「Gmail/Google 应用修复」即可。诊断日志：{}",
            GMAIL_PACKAGE, log_path
        );
    }
    let verdict = match launch {
        GmailLaunch::Resumed => "修复后已为你重新打开 Gmail 且已进入前台，请看手机画面确认能正常看邮件",
        GmailLaunch::AliveNotResumed => "修复后 Gmail 进程已起来但未确认进入前台，请手动点 Gmail 图标再试一次",
        GmailLaunch::NotRunning => "修复后 Gmail 仍未起来（仍闪退），请把诊断日志发给开发者，并注明打开 Gmail 时的画面",
    };
    let crash: String = crash_excerpt.trim().chars().take(300).collect();
    format!(
        "Gmail/Google 应用修复完成{}。Gmail 版本：{}；当前 WebView：{}；{}{}、启用 WebView/Trichrome/GMS、补权限并只清 Gmail 缓存（未清账号/Play 数据，不会重弹 Play 验证）。{}{}\n{}\n诊断日志：{}",
        if second_stage { "（含第二阶段 Gmail-only 重试，未清 Play/GMS 缓存）" } else { "" },
        version.unwrap_or("未知"),
        webview.unwrap_or("未确认（见诊断日志）"),
        system_note,
        if velvet_official {
            "Google 应用已换官方签名版并保持启用（已验证打开不崩）"
        } else {
            "Google 应用保持禁用（消除 Google keeps stopping 弹窗）"
        },
        verdict,
        if crash.is_empty() {
            String::new()
        } else {
            format!("\n最近崩溃线索：{}", crash.replace('\n', " | "))
        },
        conclusion.chars().take(220).collect::<String>(),
        log_path
    )
}

// ── Gmail system-copy replacement (beta.170) ──
//
// Root cause (user device logcat 2026-12-27): the google_apis
// image ships /product/app/PrebuiltGmail signed with the debug
// certificate (1975...); GMS 26.49 rejects it ("debug cert
// rejected") and Gmail flash-exits. Reinstalling from Play does
// not help: Play cannot replace the system copy (signature
// mismatch), so the debug system version stays in charge.
// Fix, in order:
//  1. Magisk overlay module laiyu_gmail placing the OFFICIAL-
//     signed PrebuiltGmail (extracted on click from Google's
//     pinned google_apis_playstore image for this API level,
//     hash-pinned per API above, never bundled in the installer)
//     at the same path system/product/app/PrebuiltGmail/.
//     A /data/app update layer (also debug) is cleared first so
//     it cannot shadow the overlay. Reboot, then verify module
//     hash == pin, pm path/version, logcat has no debug-cert
//     rejection, Gmail resumes in foreground.
//  2. Automatic fallback if that still fails: debloat module
//     (.replace hides the system copy) + pm uninstall --user 0,
//     reboot, install the same official APK as a user app,
//     verify Gmail resumes (inbox).
// Google app stays disabled, Play/GMS caches are never cleared,
// lock-cleared guard and DNS (exact beta.158) are untouched.

pub const GMAIL_MODULE_ID: &str = "laiyu_gmail";
pub const GMAIL_MODULE_DIR: &str = "/data/adb/modules/laiyu_gmail";
pub const GMAIL_MODULE_UPDATE_DIR: &str = "/data/adb/modules_update/laiyu_gmail";
pub const GMAIL_GUEST_DIR: &str = "/data/local/tmp/laiyu-gmail";
/// Guest copy of the official APK kept for the fallback install.
pub const GMAIL_GUEST_APK: &str = "/data/local/tmp/laiyu-gmail/PrebuiltGmail.apk";

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum GmailModuleMode {
    /// Official APK overlaid at the system path.
    Overlay,
    /// .replace hides the system copy (fallback user install).
    Debloat,
}

pub fn gmail_module_prop(image: &PlayImage, mode: GmailModuleMode) -> String {
    let (version, code, desc) = match mode {
        GmailModuleMode::Overlay => (
            "1.1", 2,
            format!("Official-signed PrebuiltGmail + Velvet (Google app) overlay at system paths from Google google_apis_playstore android-{} image (debug-signed system copies, beta.170/171)", image.sdk),
        ),
        GmailModuleMode::Debloat => (
            "1.2", 3,
            "Debloat debug-signed system PrebuiltGmail (.replace, official Gmail as user app) + official-signed Velvet overlay (beta.170/171 fallback)".to_string(),
        ),
    };
    format!(
        "id={}\nname=Laiyu Gmail/Google apps\nversion={}\nversionCode={}\nauthor=Laiyu\ndescription={}\n",
        GMAIL_MODULE_ID, version, code, desc
    )
}

/// Where Gmail currently lives, from `pm path` + dumpsys codePath.
#[derive(Debug, PartialEq, Eq)]
pub enum GmailLocation {
    Absent,
    /// /product/app/PrebuiltGmail (debug-signed on google_apis).
    System,
    /// /data/app update layer over a system copy (also debug
    /// here; must be cleared before the overlay can take over).
    DataUpdateOverSystem,
    /// Plain user app (fallback end state / Play install).
    UserApp,
}

pub fn gmail_location(pm_path_output: &str, dumpsys_output: &str) -> GmailLocation {
    let path = pm_path_output
        .lines()
        .find_map(|l| l.trim().strip_prefix("package:"))
        .unwrap_or("")
        .trim();
    if path.is_empty() {
        return GmailLocation::Absent;
    }
    if path.contains("/product/app/PrebuiltGmail") || path.starts_with("/product/") {
        return GmailLocation::System;
    }
    if path.starts_with("/data/app/") {
        // System flag in dumpsys means a system copy underneath.
        let is_system = dumpsys_output.lines().any(|l| {
            let t = l.trim();
            t.starts_with("flags=[") && t.contains("SYSTEM")
        });
        return if is_system {
            GmailLocation::DataUpdateOverSystem
        } else {
            GmailLocation::UserApp
        };
    }
    GmailLocation::UserApp
}

/// Does logcat prove the debug-cert rejection (root cause)?
pub fn logcat_debug_cert_rejected(logcat: &str) -> bool {
    let l = logcat.to_lowercase();
    l.contains("debug cert") && l.contains("reject")
}

/// beta.171: debug-cert rejection naming one package (Velvet
/// hypothesis evidence; absence is recorded, not assumed).
pub fn logcat_debug_cert_rejected_for(logcat: &str, package: &str) -> bool {
    let l = logcat.to_lowercase();
    l.lines().any(|line| {
        line.contains("debug cert") && line.contains("reject")
            && line.contains(&package.to_lowercase())
    })
}

/// beta.171: FATAL/AndroidRuntime block naming one package.
pub fn logcat_fatal_for(logcat: &str, package: &str) -> bool {
    let l = logcat.to_lowercase();
    let pkg = package.to_lowercase();
    l.lines().any(|line| {
        (line.contains("fatal") || line.contains("androidruntime"))
            && line.contains(&pkg)
    })
}

/// Guest script for the Gmail module (run via Magisk su):
/// `prepare-overlay|prepare-debloat`, `install-product`
/// (mounts the pushed product slice, hash-verifies the official
/// APK, copies it into the module AND to GMAIL_GUEST_APK for the
/// fallback), `finalize`, `status`. Same direct-install pattern
/// as the Play/IMEI modules; every failure is FAIL[stage]: why.
pub fn gmail_guest_script(image: &PlayImage) -> String {
    let (path, hash, _size) = image.gmail_apk;
    let (vpath, vhash, _vsize) = image.velvet_apk;
    format!(
        r#"#!/system/bin/sh
# Laiyu Gmail/Google-app system-copy fix (beta.170/171):
# official-signed PrebuiltGmail + Velvet from Google's pinned
# playstore image, hash verified in-guest, Magisk module.
W={guest}
MOD=$W/module
APK={path}
SUM={hash}
VAPK={vpath}
VSUM={vhash}
die() {{ echo "FAIL[$1]: $2"; exit 1; }}
stage() {{ echo "STAGE: $*"; }}
prepare() {{
  mode=$1
  stage "准备 Gmail 模块目录（$mode）"
  rm -rf "$MOD" || die "写入" "无法清理旧模块暂存目录 $MOD"
  mkdir -p "$MOD/system/product/app/PrebuiltGmail" "$MOD/system/product/priv-app/Velvet" || die "写入" "无法创建模块目录 $MOD"
  if [ "$mode" = "debloat" ]; then
    # .replace hides the whole debug-signed system dir at boot.
    touch "$MOD/system/product/app/PrebuiltGmail/.replace" || die "写入" "无法写入 .replace"
    # beta.171: keep the official Velvet overlay across the
    # Gmail debloat fallback (copy from the installed module
    # only when its hash still matches the pin).
    if [ "$(sha256sum "{mod_dir}/system/$VAPK" 2>/dev/null | cut -d' ' -f1)" = "$VSUM" ]; then
      cp "{mod_dir}/system/$VAPK" "$MOD/system/$VAPK" || die "写入" "保留官方 Velvet 覆盖失败"
      echo "velvet  kept official overlay"
    else
      echo "velvet  no official overlay to keep (stays disabled)"
    fi
    cat > "$MOD/module.prop" <<'PROP'
{prop_debloat}PROP
  else
    cat > "$MOD/module.prop" <<'PROP'
{prop_overlay}PROP
  fi
  grep -q "^id={mod_id}$" "$MOD/module.prop" || die "写入" "module.prop 写入不完整"
  echo "OK: prepared gmail module $mode"
}}
install_product() {{
  img=$W/product.img
  mnt=$W/mnt-product
  [ -d "$MOD" ] || die "写入" "模块暂存目录不存在（prepare 未执行）"
  [ -f "$img" ] || die "推送" "$img 不存在（product 分区镜像未推送）"
  stage "挂载 product 分区镜像"
  mkdir -p "$mnt" || die "写入" "无法创建挂载点 $mnt"
  lp=$(losetup -f -s -r "$img" 2>&1) || die "写入" "losetup product 失败：$lp"
  if ! mount -t {fs_type} -o {mount_opts} "$lp" "$mnt" 2>&1; then
    losetup -d "$lp" 2>/dev/null
    die "写入" "mount {fs_type} product 失败（见上方输出）"
  fi
  stage "校验官方 PrebuiltGmail 与 Velvet 哈希"
  got=$(sha256sum "$mnt/app/PrebuiltGmail/PrebuiltGmail.apk" 2>/dev/null | cut -d' ' -f1)
  if [ "$got" != "$SUM" ]; then
    umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null
    die "校验" "/$APK 哈希不匹配（got ${{got:-nothing}}），未复制任何文件"
  fi
  vgot=$(sha256sum "$mnt/priv-app/Velvet/Velvet.apk" 2>/dev/null | cut -d' ' -f1)
  if [ "$vgot" != "$VSUM" ]; then
    umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null
    die "校验" "/$VAPK 哈希不匹配（got ${{vgot:-nothing}}），未复制任何文件"
  fi
  stage "复制官方 Gmail 进模块（同路径覆盖系统版）"
  cp "$mnt/app/PrebuiltGmail/PrebuiltGmail.apk" "$MOD/system/$APK" \
    || {{ umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null; die "写入" "复制 Gmail 进模块失败（手机数据盘空间不足？）"; }}
  cp "$mnt/app/PrebuiltGmail/PrebuiltGmail.apk" "$W/PrebuiltGmail.apk" \
    || {{ umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null; die "写入" "保存官方 Gmail 副本失败（后备安装要用）"; }}
  stage "复制官方 Velvet 进模块（同路径覆盖系统版）"
  cp "$mnt/priv-app/Velvet/Velvet.apk" "$MOD/system/$VAPK" \
    || {{ umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null; die "写入" "复制 Velvet 进模块失败（手机数据盘空间不足？）"; }}
  umount "$mnt" 2>/dev/null
  losetup -d "$lp" 2>/dev/null
  rm -f "$img"
  sync
  echo "OK: installed gmail+velvet apks"
}}
finalize() {{
  if [ -f "$MOD/system/product/app/PrebuiltGmail/.replace" ]; then
    stage "校验 debloat 模块（.replace）"
    if [ -f "$MOD/system/$VAPK" ]; then
      vgot=$(sha256sum "$MOD/system/$VAPK" 2>/dev/null | cut -d' ' -f1)
      [ "$vgot" = "$VSUM" ] || die "校验" "模块内 system/$VAPK 哈希不匹配（got ${{vgot:-nothing}}），未装入 modules/"
      echo "velvet  system/$VAPK"
    fi
  else
    stage "校验模块内官方 Gmail 与 Velvet 哈希"
    got=$(sha256sum "$MOD/system/$APK" 2>/dev/null | cut -d' ' -f1)
    [ "$got" = "$SUM" ] || die "校验" "模块内 system/$APK 哈希不匹配（got ${{got:-nothing}}），未装入 modules/"
    echo "gmail   system/$APK"
    vgot=$(sha256sum "$MOD/system/$VAPK" 2>/dev/null | cut -d' ' -f1)
    [ "$vgot" = "$VSUM" ] || die "校验" "模块内 system/$VAPK 哈希不匹配（got ${{vgot:-nothing}}），未装入 modules/"
    echo "velvet  system/$VAPK"
  fi
  [ -f "$MOD/module.prop" ] || die "校验" "模块缺少 module.prop，未装入 modules/"
  stage "装入 Magisk 模块目录（直装 modules/，不走暂存）"
  chown -R 0:0 "$MOD" || die "写入" "模块 chown 失败"
  find "$MOD" -type d -exec chmod 0755 {{}} + || die "写入" "模块目录 chmod 失败"
  find "$MOD" -type f -exec chmod 0644 {{}} + || die "写入" "模块文件 chmod 失败"
  chcon -R u:object_r:system_file:s0 "$MOD" 2>/dev/null || true
  rm -rf {mod_dir} {mod_update_dir} || die "写入" "无法清理旧 Gmail 模块"
  mkdir -p /data/adb/modules || die "写入" "无法创建 /data/adb/modules"
  mv "$MOD" {mod_dir} || die "写入" "模块移入 {mod_dir} 失败"
  rm -f {mod_dir}/disable {mod_dir}/remove {mod_dir}/update
  sync; sync /data 2>/dev/null || true; sync
  echo "OK: gmail module installed at {mod_dir}"
  ls -a {mod_dir}
}}
status() {{
  got=$(sha256sum "{mod_dir}/system/$APK" 2>/dev/null | cut -d' ' -f1)
  if [ "$got" = "$SUM" ]; then echo "gmail   system/$APK"; elif [ -n "$got" ]; then echo "other   system/$APK"; else echo "absent  system/$APK"; fi
  if [ -f "{mod_dir}/system/product/app/PrebuiltGmail/.replace" ]; then echo "hidden  /product/app/PrebuiltGmail"; else echo "present /product/app/PrebuiltGmail"; fi
  vgot=$(sha256sum "{mod_dir}/system/$VAPK" 2>/dev/null | cut -d' ' -f1)
  if [ "$vgot" = "$VSUM" ]; then echo "velvet  system/$VAPK"; elif [ -n "$vgot" ]; then echo "other   system/$VAPK"; else echo "absent  system/$VAPK"; fi
  echo "com.google.android.gm: $(pm path com.google.android.gm | head -1)"
  echo "com.google.android.googlequicksearchbox: $(pm path com.google.android.googlequicksearchbox | head -1)"
}}
case "$1" in
  prepare-overlay) prepare overlay ;;
  prepare-debloat) prepare debloat ;;
  install-product) install_product ;;
  finalize) finalize ;;
  status) status ;;
  *) echo "usage: sh $0 prepare-overlay|prepare-debloat|install-product|finalize|status"; exit 2 ;;
esac
"#,
        guest = GMAIL_GUEST_DIR,
        path = path,
        hash = hash,
        vpath = vpath,
        vhash = vhash,
        prop_overlay = gmail_module_prop(image, GmailModuleMode::Overlay),
        prop_debloat = gmail_module_prop(image, GmailModuleMode::Debloat),
        mod_id = GMAIL_MODULE_ID,
        fs_type = image.fs_type,
        mount_opts = mount_options(image),
        mod_dir = GMAIL_MODULE_DIR,
        mod_update_dir = GMAIL_MODULE_UPDATE_DIR,
    )
}


/// Guest commands captured by the diagnostics button.
pub fn diagnostics_commands() -> Vec<&'static str> {
    vec![
        "dumpsys window windows | grep -E 'mCurrentFocus|mFocusedApp'",
        "dumpsys window windows",
        "dumpsys activity activities | grep -E 'topResumedActivity|ResumedActivity'",
        "dumpsys webviewupdate",
        "pm list packages | grep -i webview",
        "locksettings get-disabled",
        // beta.165: is a biometric/credential prompt even able
        // to launch? (2026-12-26 log: no credential window at
        // all, transparent SheetUiBuilderHostActivity on top.)
        "dumpsys biometric",
        "dumpsys fingerprint",
        "dumpsys face",
        "dumpsys lock_settings",
        "getprop debug.hwui.renderer",
        "dumpsys package com.android.vending | grep -m1 versionName",
        "pm list packages -d | grep googlequicksearchbox; dumpsys package com.google.android.googlequicksearchbox | grep -E -m4 'versionName|enabled=|codePath|signatures'",
        "sha256sum /product/priv-app/Velvet/Velvet.apk /product/app/PrebuiltGmail/PrebuiltGmail.apk 2>/dev/null; dumpsys package com.google.android.gm | grep -E -m3 'codePath|signatures'",
        "logcat -d | grep -iE 'debug cert rejected|FATAL.*googlequicksearchbox|googlequicksearchbox.*FATAL' | tail -20",
        // beta.168 Gmail flash-exit evidence.
        "pm path com.google.android.gm; dumpsys package com.google.android.gm | grep -E -m2 'versionName|enabled='",
        "dumpsys package com.google.android.gms | grep -E -m2 'versionName|enabled='; dumpsys package com.google.android.gsf | grep -m1 versionName",
        "pm list packages -d | grep -E 'webview|chrome|trichrome|googlequicksearchbox|com.google.android.gm'",
        "dumpsys package com.google.android.trichrome | grep -E -m2 'versionName|enabled='; dumpsys package com.google.android.webview | grep -E -m2 'versionName|enabled='; dumpsys package com.android.chrome | grep -E -m2 'versionName|enabled='",
        "settings get global laiyu_lock_pin_cleared; locksettings get-disabled",
        "logcat -d -t 400",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_vending_states() {
        assert_eq!(
            classify_vending("package:/product/priv-app/Phonesky/Phonesky.apk\n"),
            VendingState::Installed
        );
        assert_eq!(
            classify_vending("package:/data/app/~~x/com.android.vending-y/base.apk\n"),
            VendingState::Installed
        );
        assert_eq!(
            classify_vending("package:/product/app/LicenseChecker/LicenseChecker.apk\n"),
            VendingState::StubOnly
        );
        assert_eq!(classify_vending(""), VendingState::Absent);
        assert_eq!(
            classify_vending("package:/product/app/LicenseChecker/LicenseChecker.apk\npackage:/product/priv-app/Phonesky/Phonesky.apk\n"),
            VendingState::Installed
        );
    }

    #[test]
    fn decide_matrix() {
        assert_eq!(
            decide(&VendingState::Installed, "arm64-v8a", "34", false),
            PlayDecision::OpenExisting
        );
        assert_eq!(
            decide(&VendingState::StubOnly, "x86_64", "35", true),
            PlayDecision::Install
        );
        assert_eq!(
            decide(&VendingState::Absent, "x86_64", "35", true),
            PlayDecision::Install
        );
        assert_eq!(
            decide(&VendingState::StubOnly, "arm64-v8a", "35", true),
            PlayDecision::UnsupportedAbi
        );
        // beta.167: API 34 installs (user api34 phone), API 33 not.
        assert_eq!(
            decide(&VendingState::StubOnly, "x86_64", "34", true),
            PlayDecision::Install
        );
        assert_eq!(
            decide(&VendingState::Absent, "x86_64", "34", true),
            PlayDecision::Install
        );
        assert_eq!(
            decide(&VendingState::StubOnly, "x86_64", "33", true),
            PlayDecision::UnsupportedSdk
        );
        assert_eq!(
            decide(&VendingState::StubOnly, "x86_64", "34", false),
            PlayDecision::NoPlayServices
        );
        assert!(image_for_sdk("34").is_some());
        assert!(image_for_sdk("35").is_some());
        assert!(image_for_sdk("36").is_none());
        assert_eq!(
            decide(&VendingState::StubOnly, "x86_64", "35", false),
            PlayDecision::NoPlayServices
        );
    }

    #[test]
    fn sha256_known_answers() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 1,000,000 x 'a' (FIPS example), fed in odd-sized chunks.
        let mut h = Sha256::new();
        let chunk = [b'a'; 999];
        let mut left = 1_000_000usize;
        while left > 0 {
            let take = std::cmp::min(chunk.len(), left);
            h.update(&chunk[..take]);
            left -= take;
        }
        assert_eq!(
            h.finish_hex(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn sha256_file_streams_large_file() {
        // Regression: hashing the 1.7 GB zip used a 1 MiB stack
        // buffer and crashed on Windows. File path must stream.
        let path = std::env::temp_dir().join("laiyu-playstore-sha-test.bin");
        std::fs::write(&path, vec![b'a'; 1_000_000]).unwrap();
        let got = sha256_file_hex(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            got,
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn guest_script_carries_pins_and_paths() {
        for image in [&IMAGE_34, &IMAGE_35] {
            let s = guest_script(image);
            for (path, hash) in image.files.iter() {
                assert!(s.contains(path), "script missing {}", path);
                assert!(s.contains(hash), "script missing hash for {}", path);
                assert_eq!(hash.len(), 64, "pin for {} not sha256", path);
            }
            assert!(s.contains("LicenseChecker"));
            assert!(s.contains("install-system_ext"));
            assert!(s.contains("install-product"));
            assert!(s.contains("FAIL["));
            assert!(!s.contains("-S "), "guest script must not use losetup -S");
            assert!(
                s.contains(&format!("mount -t {} -o {}", image.fs_type, mount_options(image))),
                "script must mount {} slices as {}",
                image.sdk,
                image.fs_type
            );
            assert_ne!(image.slices[0].offset, 0);
            assert_ne!(image.slices[1].offset, 0);
            assert!(image.slices[0].offset + image.slices[0].size <= image.slices[1].offset);
            assert_eq!(image.zip_sha256.len(), 64);
            assert_eq!(image.zip_sha1.len(), 40);
        }
        // API 34 partitions are ext4, API 35 erofs (measured).
        assert_eq!(IMAGE_34.fs_type, "ext4");
        assert_eq!(IMAGE_35.fs_type, "erofs");
        assert!(guest_script(&IMAGE_34).contains("ro,noload"));
        assert!(!guest_script(&IMAGE_35).contains("noload"));
    }

    #[test]
    fn module_layout_maps_partitions_and_hides_stub() {
        // beta.152: Magisk systemless layout. system/product ->
        // /product, system/system_ext -> /system_ext; the stub is
        // hidden with .replace; direct install into modules/,
        // never modules_update staging; no verity/remount/overlay.
        assert_eq!(
            module_rel_path("product/priv-app/Phonesky/Phonesky.apk"),
            "system/product/priv-app/Phonesky/Phonesky.apk"
        );
        assert_eq!(
            module_rel_path(
                "system_ext/priv-app/GoogleServicesFramework/GoogleServicesFramework.apk"
            ),
            "system/system_ext/priv-app/GoogleServicesFramework/GoogleServicesFramework.apk"
        );
        for image in [&IMAGE_34, &IMAGE_35] {
            for (path, _) in image.files.iter() {
                assert!(module_rel_path(path).starts_with("system/"));
            }
        }
        let prop = module_prop(&IMAGE_34);
        assert!(prop.contains("android-34"));
        assert!(prop.contains(&format!("id={}", MODULE_ID)));
        assert!(prop.contains(&format!("versionCode={}", MODULE_VERSION_CODE)));
        let s = guest_script(&IMAGE_35);
        assert!(s.contains(".replace"), "stub must be hidden via .replace");
        assert!(s.contains(MODULE_DIR), "script must direct-install to modules/");
        assert!(s.contains("prepare"));
        assert!(s.contains("finalize"));
        assert!(s.contains("chcon -R u:object_r:system_file:s0"));
        assert!(s.contains("sync"));
        // The dead beta.147-151 route must not come back.
        assert!(!s.contains("remount"), "no remount in module route");
        assert!(!s.contains("veritymode"), "no verity handling in module route");
        assert!(!s.contains("overlay"), "no overlay in module route");
        assert!(!s.contains("touch /$p"), "no writable-partition probe");
    }

    #[test]
    fn guest_space_preflight_covers_slice_plus_module() {
        // Peak guest usage: largest slice + assembled module.
        for image in [&IMAGE_34, &IMAGE_35] {
            let largest = image.slices.iter().map(|s| s.size).max().unwrap();
            assert!(image.guest_free_needed() >= largest + image.files_total);
            assert!(image.files_total > 200 * 1024 * 1024);
            assert!(image.files_total < 400 * 1024 * 1024);
        }
    }

    #[test]
    fn df_avail_parsing() {
        let normal = "Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/block/dm-47 6291456 4000000 2291456 64% /data\n";
        assert_eq!(parse_df_avail_bytes(normal), Some(2291456 * 1024));
        let wrapped = "Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/block/by-name/userdata\n 6291456 4000000 2291456 64% /data\n";
        assert_eq!(parse_df_avail_bytes(wrapped), Some(2291456 * 1024));
        assert_eq!(parse_df_avail_bytes(""), None);
        assert_eq!(parse_df_avail_bytes("garbage"), None);
    }

    #[test]
    fn download_plan_matrix() {
        assert_eq!(download_plan(0, 100), DownloadPlan::Fresh);
        assert_eq!(download_plan(40, 100), DownloadPlan::ResumeFrom(40));
        assert_eq!(download_plan(100, 100), DownloadPlan::DiscardOversize);
        assert_eq!(download_plan(140, 100), DownloadPlan::DiscardOversize);
    }

    #[test]
    fn reg_proxy_parsing() {
        let on = "HKEY_CURRENT_USER\\...\\Internet Settings\n    ProxyEnable    REG_DWORD    0x1\n    ProxyServer    REG_SZ    127.0.0.1:7890\n";
        assert_eq!(parse_reg_proxy(on).as_deref(), Some("http://127.0.0.1:7890"));
        let per_proto = "    ProxyEnable    REG_DWORD    0x1\n    ProxyServer    REG_SZ    http=127.0.0.1:8080;https=127.0.0.1:8443\n";
        assert_eq!(parse_reg_proxy(per_proto).as_deref(), Some("http://127.0.0.1:8443"));
        let off = "    ProxyEnable    REG_DWORD    0x0\n    ProxyServer    REG_SZ    127.0.0.1:7890\n";
        assert_eq!(parse_reg_proxy(off), None);
        assert_eq!(parse_reg_proxy(""), None);
    }

    #[test]
    fn fs_magic_check() {
        let mut head = vec![0u8; 2048];
        assert!(!fs_magic_ok(&IMAGE_35, &head));
        assert!(!fs_magic_ok(&IMAGE_34, &head));
        head[1024..1028].copy_from_slice(&[0xE2, 0xE1, 0xF5, 0xE0]);
        assert!(fs_magic_ok(&IMAGE_35, &head));
        assert!(!fs_magic_ok(&IMAGE_34, &head), "erofs head is not ext4");
        assert!(!fs_magic_ok(&IMAGE_35, &head[..100]));
        let mut head34 = vec![0u8; 2048];
        head34[1080..1082].copy_from_slice(&[0x53, 0xEF]);
        assert!(fs_magic_ok(&IMAGE_34, &head34));
        assert!(!fs_magic_ok(&IMAGE_35, &head34), "ext4 head is not erofs");
    }

    #[test]
    fn extract_slices_streams_ranges() {
        // Synthetic image: byte i = (i % 251) as u8, 100_000 bytes.
        let img: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let slices = [
            Slice { part: "a", offset: 1_000, size: 5_000 },
            Slice { part: "b", offset: 60_000, size: 40_000 },
        ];
        let mut out_a: Vec<u8> = Vec::new();
        let mut out_b: Vec<u8> = Vec::new();
        let mut writers: Vec<&mut dyn std::io::Write> = vec![&mut out_a, &mut out_b];
        let mut reader = std::io::Cursor::new(img.clone());
        let read = extract_slices(&mut reader, &slices, &mut writers).unwrap();
        assert_eq!(read, 100_000);
        assert_eq!(out_a, img[1_000..6_000]);
        assert_eq!(out_b, img[60_000..100_000]);
    }

    #[test]
    fn boot_timeout_is_stage_tagged() {
        let err = boot_timeout_err(BOOT_TIMEOUT_SECS);
        assert!(err.starts_with("【阶段：等待开机】"), "got: {}", err);
        assert!(err.contains("300"));
        assert_eq!(STAGE_AUTO_RESTART, "自动重启中");
        assert!(err.contains("Play 模块已装入"));
        assert_eq!(STAGE_RESUME, "继续安装");
    }

    #[test]
    fn stage_err_and_tail() {
        assert_eq!(stage_err("下载", " boom \n"), "【阶段：下载】boom");
        assert_eq!(tail_lines("a\n\nb\nc\n", 2), "b\nc");
        assert_eq!(tail_lines("", 3), "");
    }

    #[test]
    fn sign_in_fix_covers_webview_renderer_keyguard_pin() {
        let cmds = sign_in_fix_commands(false).join("\n");
        assert!(cmds.contains("pm enable com.google.android.webview"));
        assert!(cmds.contains("pm enable com.android.webview"));
        assert!(cmds.contains("set-webview-implementation com.google.android.webview"));
        assert!(cmds.contains("setprop debug.hwui.renderer skiagl"));
        assert!(cmds.contains("lockscreen.disabled 0"));
        assert!(cmds.contains("locksettings set-disabled false"));
        assert!(!cmds.contains("locksettings set-pin"), "PIN set is verify-first flow, not a blind fix command");
        assert!(cmds.contains("pm enable com.google.android.gms"));
        // beta.169: Velvet always disabled via
        // velvet_fix_commands; Chrome WebView fallback present.
        assert!(!cmds.contains("googlequicksearchbox"));
        // Marker-aware lock: cleared re-asserts disabled and
        // never re-enables keyguard (Play verification return).
        let cleared = sign_in_fix_commands(true).join("\n");
        assert!(cleared.contains("lockscreen.disabled 1"));
        assert!(cleared.contains("locksettings set-disabled true"));
        assert!(cleared.contains("laiyu_lock_pin_cleared 1"));
        assert!(!cleared.contains("lockscreen.disabled 0"));
        assert!(!cleared.contains("set-disabled false"));
        assert!(!cleared.contains("set-pin"));
        assert!(cmds.contains("pm enable com.android.chrome"));
        // AOSP WebView selected before Google's so an absent
        // Google provider cannot leave nothing selected.
        let pos = |k: &str| cmds.find(k).unwrap();
        assert!(pos("set-webview-implementation com.android.chrome")
            < pos("set-webview-implementation com.android.webview"));
        assert!(pos("set-webview-implementation com.android.webview")
            < pos("set-webview-implementation com.google.android.webview"));
    }

    #[test]
    fn gmail_repair_helpers() {
        // beta.169 regression: Velvet ALWAYS disabled, even
        // with Gmail (beta.168 enable -> Google keeps stopping
        // dialog returned, Gmail still crashed).
        // beta.171: Velvet enabled ONLY when official overlay
        // hash-verified; otherwise always disabled.
        let velvet = velvet_fix_commands(false).join("\n");
        assert!(velvet.contains("pm disable com.google.android.googlequicksearchbox"));
        assert!(!velvet.contains("pm enable com.google.android.googlequicksearchbox"));
        let velvet_ok = velvet_fix_commands(true).join("\n");
        assert!(velvet_ok.contains("pm enable com.google.android.googlequicksearchbox"));
        assert!(!velvet_ok.contains("pm disable com.google.android.googlequicksearchbox"));
        // Repair: cache-only, never full data clear of Gmail/GMS.
        let cmds = gmail_repair_commands(false).join("\n");
        assert!(cmds.contains("pm enable com.google.android.gm"));
        assert!(cmds.contains("pm clear --cache-only com.google.android.gm"));
        assert!(!cmds.contains("pm clear com.google.android.gm"));
        assert!(!cmds.contains("pm clear com.google.android.gms"));
        let pos = |k: &str| cmds.find(k).unwrap();
        assert!(pos("set-webview-implementation com.android.chrome")
            < pos("set-webview-implementation com.google.android.webview"));
        assert!(gmail_second_stage_commands(false).iter()
            .all(|c| !c.starts_with("pm clear com.")));
        // beta.169: repair disables Google app, never enables
        // it; no Play/GMS/GSF cache clear anywhere (that
        // re-triggered Play purchase verification).
        assert!(cmds.contains("pm disable com.google.android.googlequicksearchbox"));
        assert!(!cmds.contains("pm enable com.google.android.googlequicksearchbox"));
        assert!(cmds.contains("pm enable com.google.android.trichrome"));
        for stage in [cmds.clone(), gmail_second_stage_commands(false).join("\n")] {
            assert!(!stage.contains("pm clear --cache-only com.android.vending"));
            assert!(!stage.contains("pm clear --cache-only com.google.android.gms"));
            assert!(!stage.contains("pm clear --cache-only com.google.android.gsf"));
            assert!(!stage.contains("pm enable com.google.android.googlequicksearchbox"));
        }
        let guard = lock_cleared_guard_commands().join("\n");
        assert!(guard.contains("laiyu_lock_pin_cleared 1"));
        assert!(guard.contains("set-disabled true"));
        assert!(!guard.contains("vending"));
        // Crash classification one-liners.
        assert!(classify_gmail_crash("E AndroidRuntime: FATAL EXCEPTION Process: com.google.android.gm\nE chromium: No WebView installed").contains("WebView"));
        assert!(classify_gmail_crash("FATAL com.google.android.gm java.lang.UnsatisfiedLinkError dlopen failed").contains("原生库"));
        assert!(classify_gmail_crash("nothing").contains("未抓到"));
        assert!(gmail_launch_command().contains(GMAIL_PACKAGE));
        // Parsers never guess.
        assert_eq!(parse_package_version("  versionName=2024.01\n").as_deref(), Some("2024.01"));
        assert_eq!(parse_package_version("nothing"), None);
        assert_eq!(
            parse_current_webview("Current WebView package (name, version): (com.google.android.webview, 124)").as_deref(),
            Some("com.google.android.webview"));
        assert_eq!(parse_current_webview("no provider"), None);
        assert_eq!(gmail_launch_verdict("topResumedActivity=x com.google.android.gm/.ui.MailActivity", ""),
            GmailLaunch::Resumed);
        assert_eq!(gmail_launch_verdict("com.android.launcher3", "1234"), GmailLaunch::AliveNotResumed);
        assert_eq!(gmail_launch_verdict("com.android.launcher3", ""), GmailLaunch::NotRunning);
        let log = "I noise\nE AndroidRuntime: FATAL EXCEPTION Process: com.google.android.gm\nE chromium: No WebView installed\n";
        let ex = extract_crash_excerpt(log, 5);
        assert!(ex.contains("FATAL") && ex.contains("WebView") && !ex.contains("noise"));
        let sum = gmail_summary(true, Some("2024.01"), Some("com.google.android.webview"),
            &GmailLaunch::Resumed, false, "", "结论：测试", "/tmp/g.log", "已用官方签名版覆盖系统版 Gmail；", false);
        assert!(sum.contains("Gmail") && sum.contains("前台") && sum.contains("/tmp/g.log"));
        assert!(sum.contains("Google 应用保持禁用"));
        assert!(sum.contains("结论：测试"));
        let sum2 = gmail_summary(true, Some("2024.01"), None,
            &GmailLaunch::Resumed, false, "", "", "/tmp/g.log", "", true);
        assert!(sum2.contains("Google 应用已换官方签名版并保持启用"));
        assert!(gmail_summary(false, None, None, &GmailLaunch::NotRunning, false, "", "", "/tmp/g.log", "", false)
            .contains("还没装 Gmail"));
        assert!(diagnostics_commands().iter().any(|c| c.contains("com.google.android.gm")));
        // beta.170: debug-signed system Gmail root cause + pins.
        assert!(classify_gmail_crash("E GMS: debug cert rejected for com.google.android.gm").contains("debug 签名"));
        assert!(logcat_debug_cert_rejected("Debug Cert Rejected"));
        assert!(logcat_debug_cert_rejected_for(
            "E GMS: debug cert rejected pkg=com.google.android.googlequicksearchbox",
            GOOGLE_APP_PACKAGE));
        assert!(!logcat_debug_cert_rejected_for(
            "E GMS: debug cert rejected pkg=com.google.android.gm",
            GOOGLE_APP_PACKAGE));
        assert!(logcat_fatal_for(
            "E AndroidRuntime: FATAL EXCEPTION Process: com.google.android.googlequicksearchbox",
            GOOGLE_APP_PACKAGE));
        assert!(!logcat_fatal_for("all good", GOOGLE_APP_PACKAGE));
        assert!(velvet_launch_command().contains(GOOGLE_APP_PACKAGE));
        assert_eq!(package_launch_verdict(
            "topResumedActivity=x com.google.android.googlequicksearchbox/.SearchActivity", "",
            GOOGLE_APP_PACKAGE), GmailLaunch::Resumed);
        assert!(!logcat_debug_cert_rejected("all good"));
        assert_eq!(IMAGE_35.gmail_apk.1, "fbea0af592838834fe5cbeb6d1dc9b2ba5985cf833721c7f96649b2328fdad90");
        assert_eq!(IMAGE_34.gmail_apk.1, "8f1b72d9a53a5d506421449e58f535ef933b38e371f91eb09e2638da3d7a48bf");
        // beta.171 Velvet pins (measured 2026-12-30 from pinned
        // playstore zips, Google cert f0fd6c5b; google_apis
        // Velvet is debug-signed cert 1975b2f1, same as Gmail).
        assert_eq!(IMAGE_35.velvet_apk.1, "bcdb6254fb3030fa888c13338aa91cf0ff06d6cc855816937715c08e25acd622");
        assert_eq!(IMAGE_35.velvet_apk.2, 280_684_289);
        assert_eq!(IMAGE_34.velvet_apk.1, "450640b6a48a1d3f725c7a15cd085676fc3ccf0cf2d5b5ec68544f5d4f58f577");
        assert_eq!(IMAGE_34.velvet_apk.2, 261_940_032);
        assert_eq!(gmail_location("package:/product/app/PrebuiltGmail/PrebuiltGmail.apk", ""), GmailLocation::System);
        assert_eq!(gmail_location("package:/data/app/~~x/com.google.android.gm-y/base.apk", "    flags=[ SYSTEM HAS_CODE ]"), GmailLocation::DataUpdateOverSystem);
        assert_eq!(gmail_location("package:/data/app/~~x/com.google.android.gm-y/base.apk", "    flags=[ HAS_CODE ]"), GmailLocation::UserApp);
        assert_eq!(gmail_location("", ""), GmailLocation::Absent);
        for img in [&IMAGE_34, &IMAGE_35] {
            let script = gmail_guest_script(img);
            assert!(script.contains(img.gmail_apk.1));
            assert!(script.contains(img.velvet_apk.1));
            assert!(script.contains("system/product/priv-app/Velvet"));
            assert!(script.contains("system/product/app/PrebuiltGmail/.replace"));
            assert!(script.contains("prepare-overlay") && script.contains("prepare-debloat"));
            assert!(!script.contains("pm clear"));
            assert!(gmail_module_prop(img, GmailModuleMode::Overlay).contains("id=laiyu_gmail"));
        }
    }

    #[test]
    fn pin_outcome_classification() {
        assert_eq!(classify_pin_result(true, "Pin set"), PinOutcome::SetByUs);
        // beta.160 regression: failure mentioning credential/old
        // is Failed(raw), never Existing — the user had no
        // lockscreen password and 1234 was silently never set.
        assert_eq!(
            classify_pin_result(false, "java.lang.IllegalStateException: Old credential required"),
            PinOutcome::Failed("java.lang.IllegalStateException: Old credential required".into())
        );
        assert_eq!(
            classify_pin_result(false, "credential already set"),
            PinOutcome::Failed("credential already set".into())
        );
        let s = sign_in_fix_summary(&PinOutcome::SetByUs, true, false);
        assert!(s.contains(FALLBACK_LOCK_PIN) && s.contains("Use password"));
        assert!(sign_in_fix_summary(&PinOutcome::Existing, false, false).contains("未改动"));
        assert!(sign_in_fix_summary(&PinOutcome::AlreadyFallback, true, true).contains("已校验"));
        let f = sign_in_fix_summary(&PinOutcome::Failed("boom".into()), false, false);
        assert!(f.contains("boom") && f.contains("手动设"));
        // Credential-type parsing never guesses.
        assert_eq!(
            parse_credential_type("  credentialType=2\n").as_deref(),
            Some("2")
        );
        assert_eq!(parse_credential_type("nothing here"), None);
        assert!(credential_type_is_none("none"));
        assert!(credential_type_is_none("0"));
        assert!(!credential_type_is_none("2"));
        let attempts = pin_set_attempt_commands().join("\n");
        assert!(attempts.contains(&format!("locksettings set-pin {}", FALLBACK_LOCK_PIN)));
        assert!(attempts.contains("--old ''"));
        assert!(diagnostics_commands().iter().any(|c| c.contains("lock_settings")));
    }

    #[test]
    fn focus_activity_and_logcat_filter() {
        let win = "  mCurrentFocus=Window{abc u0 com.android.systemui/com.android.systemui.biometrics.ui.BiometricPromptActivity}\n";
        assert!(parse_focus_activity(win).unwrap().contains("BiometricPromptActivity"));
        let act = "    topResumedActivity=ActivityRecord{x u0 com.google.android.gms/.auth.uiflows.addaccount.PreAddAccountActivity t1}\n";
        assert!(parse_focus_activity(act).unwrap().contains("PreAddAccountActivity"));
        assert_eq!(parse_focus_activity("mCurrentFocus=null"), None);
        assert_eq!(parse_focus_activity(""), None);
        let log = "I noise line\nE AndroidRuntime: FATAL EXCEPTION\nI Keyguard: showing\nI other\n";
        let f = filter_sign_in_logcat(log, 10);
        assert!(f.contains("FATAL") && f.contains("Keyguard") && !f.contains("noise"));
        assert!(gpu_hint("host").contains("-Vulkan"));
        assert!(gpu_hint("software").contains("软件渲染"));
        assert!(diagnostics_commands().iter().any(|c| c.contains("webviewupdate")));
        assert!(diagnostics_commands().iter().any(|c| c.contains("mCurrentFocus")));
        // beta.160: full window dump captured for FLAG_SECURE parse.
        assert!(diagnostics_commands()
            .iter()
            .any(|c| *c == "dumpsys window windows"));
    }

    #[test]
    fn focused_window_secure_flag_parsing() {
        // Secure credential window (fl has 0x2000 bit).
        let secure = "\
Window #0 Window{aaa u0 com.android.vending/com.android.vending.AssetBrowserActivity}:
  mAttrs={(0,0)(fillxfill) ty=BASE_APPLICATION fl=0x81810100}
Window #1 Window{bbb u0 com.android.systemui/com.android.systemui.biometrics.ui.BiometricPromptActivity}:
  mAttrs={(0,0)(fillxfill) ty=APPLICATION fl=0x2008}
  mCurrentFocus=Window{bbb u0 com.android.systemui/com.android.systemui.biometrics.ui.BiometricPromptActivity}
";
        assert_eq!(parse_focused_window_secure(secure), Some(true));
        // Same dump, focus on the non-secure store window.
        let plain = secure.replace(
            "mCurrentFocus=Window{bbb u0 com.android.systemui/com.android.systemui.biometrics.ui.BiometricPromptActivity}",
            "mCurrentFocus=Window{aaa u0 com.android.vending/com.android.vending.AssetBrowserActivity}",
        );
        assert_eq!(parse_focused_window_secure(&plain), Some(false));
        // Unknown formats never guess.
        assert_eq!(parse_focused_window_secure(""), None);
        assert_eq!(parse_focused_window_secure("mCurrentFocus=null"), None);
        assert_eq!(
            parse_focused_window_secure(
                "mCurrentFocus=Window{x u0 com.example/.Main}\n"
            ),
            None
        );
    }

    #[test]
    fn credential_focus_and_pin_entry_safety() {
        assert!(is_credential_focus(
            "Window{x u0 com.android.systemui/com.android.systemui.biometrics.ui.BiometricPromptActivity}"
        ));
        assert!(is_credential_focus(
            "com.android.settings/.password.ConfirmDeviceCredentialActivity"
        ));
        assert!(!is_credential_focus(
            "Window{x u0 com.android.vending/com.android.vending.AssetBrowserActivity}"
        ));
        // PIN is verified before it is ever typed.
        assert!(pin_verify_command().contains("locksettings verify"));
        assert!(pin_verify_command().contains(FALLBACK_LOCK_PIN));
        assert!(classify_pin_verify(
            true,
            "Lock credential verified successfully"
        ));
        assert!(!classify_pin_verify(false, "Lock credential verified"));
        assert!(!classify_pin_verify(true, "Failed to verify"));
        // beta.165: digit keyevents 8/9/10/11 + enter 66, in
        // order, NOT input text (IME path ignored by the secure
        // PIN pad); wake+dismiss-keyguard first; input text is
        // only the fallback.
        assert_eq!(
            pin_entry_commands(),
            vec![
                "input keyevent 8".to_string(),
                "input keyevent 9".to_string(),
                "input keyevent 10".to_string(),
                "input keyevent 11".to_string(),
                "input keyevent 66".to_string(),
            ]
        );
        assert_eq!(
            pin_wake_commands(),
            vec![
                "input keyevent 224".to_string(),
                "wm dismiss-keyguard".to_string(),
            ]
        );
        let fb = pin_entry_fallback_commands().join("\n");
        assert!(fb.contains(&format!("input text {}", FALLBACK_LOCK_PIN)));
        assert!(fb.contains("input keyevent 66"));
        // beta.165 diagnostics summary is bounded, no dump.
        let sum = diagnostics_summary(
            &"com.android.vending/.billing.acquire ".repeat(50),
            Some(true),
            true,
            &"修复说明".repeat(500),
            "F:\\device\\delta_station\\play-signin-diagnostics.log",
        );
        assert!(sum.contains("摘要") && sum.contains("FLAG_SECURE"));
        assert!(sum.contains("play-signin-diagnostics.log"));
        assert!(sum.chars().count() < 800, "summary must stay short: {}", sum.chars().count());
        assert!(diagnostics_summary("", None, false, "ok", "/tmp/x.log").contains("焦点：未知"));
        assert!(sum.contains("密码窗：未拉起"));
        // beta.165 stuck-sheet classification from the real log
        // shape: transparent SheetUiBuilderHostActivity on top,
        // no credential window anywhere in the window list.
        let sheet_focus = "ActivityRecord{7507168 u0 com.android.vending/com.google.android.finsky.billing.acquire.SheetUiBuilderHostActivity t126}";
        let windows_no_cred = "Window #7 Window{x u0 InputMethod}:\nWindow #8 Window{y u0 com.android.vending/com.google.android.finsky.billing.acquire.SheetUiBuilderHostActivity}:\n    mAttrs={(0,0)(fillxfill) ty=BASE_APPLICATION fmt=TRANSPARENT";
        assert!(prompt_not_launched(sheet_focus, windows_no_cred));
        let windows_cred = format!("{}\nWindow #9 Window{{z u0 com.android.systemui/com.android.systemui.biometrics.ui.BiometricPromptActivity}}:", windows_no_cred);
        assert!(!prompt_not_launched(sheet_focus, &windows_cred));
        assert!(!prompt_not_launched("com.android.vending/.AssetBrowserActivity", windows_no_cred));
        let rec = stuck_sheet_recovery_commands().join("\n");
        assert!(rec.contains("input keyevent 4"));
        assert!(rec.contains("am force-stop com.android.vending"));
        assert!(rec.contains("pm clear --cache-only com.android.vending"));
        assert!(!rec.contains("pm clear com.android.vending"), "cache only, never wipe Play data");
        assert!(pin_reregister_clear_command().contains("locksettings clear --old"));
        // beta.165 clear-credential bypass: fallback PIN only
        // when verified, root variants after, never guess.
        let cc = clear_credential_commands(true).join("\n");
        assert!(cc.contains("locksettings clear --old 1234"));
        assert!(cc.contains("su -c 'locksettings clear'"));
        let cc2 = clear_credential_commands(false).join("\n");
        assert!(!cc2.contains("--old 1234"), "never guess a user PIN: {}", cc2);
        let after = after_clear_credential_commands().join("\n");
        assert!(after.contains("locksettings set-disabled true"));
        assert!(after.contains("laiyu_lock_pin_cleared 1"));
        assert!(after.contains("AssetBrowserActivity"));
        assert!(credential_cleared("credentialType=none", false));
        assert!(!credential_cleared("credentialType=2", false));
        assert!(!credential_cleared("credentialType=none", true));
        assert!(credential_cleared("SeparateChallenge: false", false));
        assert!(!credential_cleared("synthetic_password_abc .spblob", false));
        // beta.165 fingerprint route parsing.
        assert!(fingerprint_sensor_present("FingerprintService:\n  mDaemon: ok"));
        assert!(!fingerprint_sensor_present(""));
        assert!(!fingerprint_sensor_present("No fingerprint hardware not present"));
        assert!(fingerprint_enrolled("enrolledFingerprints: [Fingerprint{1}]"));
        assert!(fingerprint_enrolled("User 0 enrolled count: 1"));
        assert!(!fingerprint_enrolled("enrolledFingerprints: [] count: 0"));
        assert!(fingerprint_enroll_intents()[0].contains("FINGERPRINT_ENROLL"));
        // beta.164: the explicit click always inputs (after PIN
        // verify). Focus must never block: unknown focus
        // (beta.162 焦点：未知), Play billing acquire activity
        // (beta.163 user screenshot), and even the store page
        // are all allowed on explicit click.
        assert!(pin_entry_allowed("", None));
        assert!(pin_entry_allowed("  ", None));
        assert!(pin_entry_allowed(
            "Window{x u0 com.android.systemui/com.android.systemui.biometrics.ui.BiometricPromptActivity}",
            None
        ));
        assert!(pin_entry_allowed(
            "Window{x u0 com.example/.Secure}",
            Some(true)
        ));
        assert!(pin_entry_allowed(
            "ActivityRecord{a63d5a7 u0 com.android.vending/com.google.android.finsky.billing.acquire.Sh t124}",
            Some(false)
        ));
        assert!(pin_entry_allowed(
            "Window{x u0 com.android.vending/com.android.vending.AssetBrowserActivity}",
            Some(false)
        ));
        assert!(pin_entry_allowed(
            "Window{x u0 com.android.vending/com.android.vending.AssetBrowserActivity}",
            None
        ));
        let g = secure_window_guidance();
        assert!(g.contains("谷歌账号密码") && g.contains("指纹验证"));
        assert!(g.contains("前提错了"), "auto-PIN premise corrected");
    }
    #[test]
    fn auto_enroll_decisions_from_uiautomator() {
        // beta.166: enrollment wizard is FLAG_SECURE (black in
        // mirroring) but uiautomator dump still returns labels.
        let pin = parse_uiautomator_nodes(
            "<hierarchy><node text=\"Enter your PIN\" resource-id=\"com.android.settings:id/pin_entry\" clickable=\"false\" bounds=\"[0,100][1080,200]\" /><node text=\"1\" clickable=\"true\" bounds=\"[0,1000][360,1200]\" /><node text=\"2\" clickable=\"true\" bounds=\"[360,1000][720,1200]\" /></hierarchy>",
        );
        assert_eq!(decide_enroll_action(&pin, 0, false), EnrollAction::EnterPin);
        assert_eq!(decide_enroll_action(&pin, 2, false), EnrollAction::Wait);
        assert_eq!(keypad_tap(&pin, "1"), Some((180, 1100)));
        let consent = parse_uiautomator_nodes(
            "<hierarchy><node text=\"More\" clickable=\"true\" bounds=\"[800,2200][1080,2400]\" /></hierarchy>",
        );
        assert!(matches!(decide_enroll_action(&consent, 1, false), EnrollAction::Tap(940, 2300, _)));
        assert_eq!(decide_enroll_action(&consent, 1, true), EnrollAction::Wait);
        let agree = parse_uiautomator_nodes(
            "<hierarchy><node text=\"I agree\" clickable=\"true\" bounds=\"[800,2200][1080,2400]\" /></hierarchy>",
        );
        assert!(matches!(decide_enroll_action(&agree, 1, true), EnrollAction::Tap(..)));
        let touch = parse_uiautomator_nodes(
            "<hierarchy><node text=\"Touch the sensor\" clickable=\"false\" bounds=\"[0,100][1080,200]\" /></hierarchy>",
        );
        assert_eq!(decide_enroll_action(&touch, 1, true), EnrollAction::FingerTouch);
        let done = parse_uiautomator_nodes(
            "<hierarchy><node text=\"Fingerprint added\" clickable=\"false\" bounds=\"[0,100][1080,200]\" /></hierarchy>",
        );
        assert_eq!(decide_enroll_action(&done, 1, true), EnrollAction::Done);
        assert!(screen_text_summary(&done).contains("Fingerprint added"));
        assert_eq!(decide_enroll_action(&[], 0, false), EnrollAction::Wait);
        // Sign-in fix restarts Settings so skiagl applies there.
        assert!(sign_in_fix_commands(false).iter().any(|c| c == "am force-stop com.android.settings"));
    }
}
