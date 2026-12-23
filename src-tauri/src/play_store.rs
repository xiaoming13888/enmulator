//! One-click Play Store install for google_apis phones (beta.147).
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
//! SHA-256, place them into the phone's writable-system overlay at
//! their priv-app paths, hide the LicenseChecker stub, and cold
//! boot. Nothing Google-proprietary is bundled or redistributed by
//! Laiyu: on click, the official image zip is downloaded from
//! Google's dl.google.com, hash-checked against the pin below, and
//! only the product/system_ext partition slices are extracted from
//! `system.img` and pushed one at a time (guest peak ~1.3 GB, not
//! the whole 2.1 GB image), where a root script re-verifies every
//! file hash before copying. beta.150: the host runs
//! `adb root` + `adb remount` first (guest `remount` from a Magisk
//! su shell never set up the boot-visible overlay), every stage
//! failure names its stage with the raw error tail, the download
//! resumes and honours the Windows system proxy, and host/guest
//! disk space is preflighted.
//!
//! Pinned to android-35 x86_64 (the Delta_Station image). Other
//! Android versions / ABIs are refused with the reason shown; no
//! ARM support is claimed. The device is not Play Protect
//! certified: signing in may require registering the GSF ID at
//! google.com/android/uncertified, and Play Integrity will most
//! likely fail. That is stated in the result message, not hidden.

use std::io::Read;
use std::path::PathBuf;

/// Official image: system-images;android-35;google_apis_playstore;x86_64 r09.
pub const IMAGE_ZIP_NAME: &str = "x86_64-35_r09.zip";
pub const IMAGE_ZIP_URL: &str =
    "https://dl.google.com/android/repository/sys-img/google_apis_playstore/x86_64-35_r09.zip";
pub const IMAGE_ZIP_SIZE: u64 = 1_762_061_559;
/// SHA-1 from Google's sys-img repository XML for r09.
pub const IMAGE_ZIP_SHA1: &str = "2f0054868e6aab3c098acd3decba17a82aed4176";
/// SHA-256 measured on the r09 zip whose SHA-1 matches Google's pin.
pub const IMAGE_ZIP_SHA256: &str = "1fb5e5fd1c4b1b54bfe5558f6f361d6c10e13786acff630153e0542df356dfe6";
pub const SUPPORTED_SDK: &str = "35";
pub const SUPPORTED_ABI: &str = "x86_64";

/// (guest path under /, sha256 in the r09 Play image)
pub const PLAY_FILES: [(&str, &str); 5] = [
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
];

/// Partition offsets/sizes inside r09 system.img (super image layout
/// measured from the downloaded image; the guest script mounts the
/// product and system_ext erofs partitions read-only via losetup).
pub const PRODUCT_OFFSET: u64 = 847_249_408;
pub const PRODUCT_SIZE: u64 = 1_294_381_056;
pub const SYSTEM_EXT_OFFSET: u64 = 732_954_624;
pub const SYSTEM_EXT_SIZE: u64 = 113_352_704;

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
/// install only on the pinned android-35 x86_64 google_apis image
/// (Play services present proves the google_apis family).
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
    if sdk.trim() != SUPPORTED_SDK {
        return PlayDecision::UnsupportedSdk;
    }
    if !gms_present {
        return PlayDecision::NoPlayServices;
    }
    PlayDecision::Install
}

/// One partition slice of system.img, extracted host-side and
/// pushed on its own so the guest never holds the whole image.
pub struct Slice {
    pub part: &'static str,
    pub offset: u64,
    pub size: u64,
}

/// Slices in file order (system_ext sits before product).
pub const SLICES: [Slice; 2] = [
    Slice { part: "system_ext", offset: SYSTEM_EXT_OFFSET, size: SYSTEM_EXT_SIZE },
    Slice { part: "product", offset: PRODUCT_OFFSET, size: PRODUCT_SIZE },
];

/// Guest free space required on /data: the largest slice plus
/// headroom for the copied files and overlay bookkeeping.
pub const GUEST_FREE_NEEDED: u64 = PRODUCT_SIZE + 300 * 1024 * 1024;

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

/// True when `adb remount` only disabled verity and the phone must
/// reboot before the overlay can be set up.
pub fn remount_needs_reboot(output: &str) -> bool {
    let o = output.to_lowercase();
    o.contains("reboot")
        && (o.contains("verity") || o.contains("take effect") || o.contains("now reboot"))
}

/// Guest probe (run as root) for whether the remount overlay is
/// actually writable on both target partitions.
pub const WRITABLE_PROBE_CMD: &str =
    "test -w /product/priv-app && test -w /system_ext/priv-app && echo LAIYU_WRITABLE || echo LAIYU_READONLY";

pub fn writable_probe_ok(output: &str) -> bool {
    output.contains("LAIYU_WRITABLE") && !output.contains("LAIYU_READONLY")
}

#[derive(Debug, PartialEq, Eq)]
pub enum RemountOutcome {
    /// Overlay actually writable — proceed, whatever the remount
    /// output said about verity/reboot (beta.151 loop: the output
    /// can repeat the disable-verity demand while the overlay
    /// from the guest reboot is already mounted).
    Writable,
    /// Not writable and remount demands a reboot for verity.
    NeedsGuestReboot,
    /// Not writable, no reboot demand: let the guest script's
    /// own writable check name the failure (Magisk su -mm may
    /// still write where adb remount could not).
    NotWritable,
}

/// Decide from ACTUAL writability first, output text second.
pub fn classify_remount(output: &str, writable: bool) -> RemountOutcome {
    if writable {
        RemountOutcome::Writable
    } else if remount_needs_reboot(output) {
        RemountOutcome::NeedsGuestReboot
    } else {
        RemountOutcome::NotWritable
    }
}

/// Raw diagnostics for the second-verity-demand failure: never
/// repeat the same "restart then re-click" message (beta.151).
pub fn verity_loop_err(remount_output: &str, veritymode: &str, vbmeta_state: &str, overlay_mounts: &str) -> String {
    stage_err(
        "写入",
        &format!(
            "自动重启（guest reboot）后系统分区仍要求再次关闭校验（verity）且不可写，已停止以免反复重启。adb remount 原始输出：\n{}\nro.boot.veritymode={}\nro.boot.vbmeta.device_state={}\noverlay 挂载：\n{}\n请把这条完整发给开发者。",
            tail_lines(remount_output, 10),
            if veritymode.trim().is_empty() { "<空>" } else { veritymode.trim() },
            if vbmeta_state.trim().is_empty() { "<空>" } else { vbmeta_state.trim() },
            if overlay_mounts.trim().is_empty() { "<无>" } else { overlay_mounts.trim() },
        ),
    )
}

/// Progress stage names for the automatic restarts (beta.151:
/// the user said 那你需要自动重启呀 — one click must restart the
/// phone itself instead of telling the user to restart and
/// re-click).
pub const STAGE_AUTO_RESTART: &str = "自动重启中";
pub const STAGE_WAIT_BOOT: &str = "等待开机";
pub const STAGE_RESUME: &str = "继续安装";

/// How long to wait for sys.boot_completed=1 after an automatic
/// restart before giving up with a stage-tagged error.
pub const BOOT_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, PartialEq, Eq)]
pub enum RestartDecision {
    /// Restart the phone, wait for boot, resume the install.
    AutoRestartResume,
    /// Files written and verified: final restart so the store
    /// icon appears, then re-check.
    FinalRestart,
    Done,
}

/// One-click install restart state machine. At most one
/// verity-reboot auto-restart (a second verity demand after the
/// restart means the overlay still cannot be set up — fail with
/// the stage named instead of reboot-looping) and one final
/// restart after the files verify.
#[derive(Debug, Default)]
pub struct AutoRestartPlan {
    verity_restarts: u32,
    final_restart_done: bool,
}

impl AutoRestartPlan {
    pub fn new() -> Self {
        Self::default()
    }

    /// `adb remount` only disabled verity and demands a reboot.
    /// `loop_err` is the prebuilt raw-diagnostics error shown if
    /// this is already the second demand (never loop, never
    /// repeat the same restart instruction).
    pub fn on_remount_needs_reboot(
        &mut self,
        loop_err: String,
    ) -> Result<RestartDecision, String> {
        if self.verity_restarts >= 1 {
            return Err(loop_err);
        }
        self.verity_restarts += 1;
        Ok(RestartDecision::AutoRestartResume)
    }

    /// All files written and status-verified.
    pub fn on_install_verified(&mut self) -> RestartDecision {
        if self.final_restart_done {
            RestartDecision::Done
        } else {
            self.final_restart_done = true;
            RestartDecision::FinalRestart
        }
    }

    pub fn verity_restarts(&self) -> u32 {
        self.verity_restarts
    }
}

/// Stage-tagged boot-timeout error (never a hang, never blank).
pub fn boot_timeout_err(timeout_secs: u64) -> String {
    stage_err(
        STAGE_WAIT_BOOT,
        &format!(
            "自动重启后等待手机开机超时（{} 秒，sys.boot_completed 未变为 1）。手机可能仍在开机或已卡住；镜像已缓存，等手机开机后再次点击「安装 Play 商店」会继续（不用重新下载）。",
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

/// EROFS superblock magic (0xE0F5E1E2, little-endian) sits at
/// offset 1024 of each partition slice; checking it host-side
/// catches a changed image layout before anything is pushed.
pub fn erofs_magic_ok(slice_head: &[u8]) -> bool {
    slice_head.len() >= 1028 && slice_head[1024..1028] == [0xE2, 0xE1, 0xF5, 0xE0]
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

/// Guest install script (run as root, one partition per call:
/// `install-system_ext`, `install-product`, `status`). The host
/// has already run adb root + adb remount; the script verifies
/// every file hash inside the pushed slice before copying, and
/// every failure prints `FAIL[stage]: reason` on stdout (the host
/// now captures stdout on failure too — beta.149 lost it).
pub fn guest_script() -> String {
    let mut files = String::new();
    for (path, hash) in PLAY_FILES.iter() {
        files.push_str(&format!("{} {}\n", path, hash));
    }
    format!(
        r#"#!/system/bin/sh
# Laiyu Play Store install: five files from Google's official
# google_apis_playstore android-35 x86_64 r09 image, hash-verified
# in-guest before copying into the writable-system overlay.
W={guest}
FILES="
{files}"
STUB=product/app/LicenseChecker
die() {{ echo "FAIL[$1]: $2"; exit 1; }}
stage() {{ echo "STAGE: $*"; }}
writable() {{
  stage "检查系统分区可写"
  remount 2>&1 | tail -3
  for p in product system_ext; do
    if ! touch /$p/.laiyu-w 2>/dev/null; then
      mount | grep -E " /$p "
      die "写入" "/$p 不可写（adb remount 未生效：请重启手机后再点一次安装；仍失败请把这条完整发给开发者）"
    fi
    rm -f /$p/.laiyu-w
  done
}}
install_part() {{
  part=$1
  img=$W/$part.img
  mnt=$W/mnt-$part
  [ -f "$img" ] || die "推送" "$img 不存在（$part 分区镜像未推送）"
  writable
  stage "挂载 $part 分区镜像"
  mkdir -p "$mnt" || die "写入" "无法创建挂载点 $mnt"
  lp=$(losetup -f -s -r "$img" 2>&1) || die "写入" "losetup $part 失败：$lp"
  if ! mount -t erofs -o ro "$lp" "$mnt" 2>&1; then
    losetup -d "$lp" 2>/dev/null
    die "写入" "mount erofs $part 失败（见上方输出）"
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
  stage "写入 $part 文件到系统分区"
  while read -r f sum; do
    [ -n "$f" ] || continue
    d=/${{f%/*}}
    if [ ! -d "$d" ]; then
      mkdir -p "$d" && chmod 755 "$d" && chcon u:object_r:system_file:s0 "$d" \
        || {{ umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null; die "写入" "创建目录 $d 失败"; }}
    fi
    cp "$mnt/${{f#$part/}}" "/$f.new" && chown root:root "/$f.new" && chmod 644 "/$f.new" \
      && chcon u:object_r:system_file:s0 "/$f.new" && mv "/$f.new" "/$f" \
      || {{ umount "$mnt" 2>/dev/null; losetup -d "$lp" 2>/dev/null; die "写入" "复制 /$f 失败"; }}
    echo "copied /$f"
  done < $W/files-$part.txt
  umount "$mnt" 2>/dev/null
  losetup -d "$lp" 2>/dev/null
  rm -f "$img"
  if [ "$part" = "product" ]; then
    rm -rf /$STUB && echo "hid /$STUB"
    pm enable com.android.vending >/dev/null 2>&1
  fi
  sync
  echo "OK: installed $part"
}}
status() {{
  echo "$FILES" | while read -r f sum; do
    [ -n "$f" ] || continue
    got=$(sha256sum "/$f" 2>/dev/null | cut -d' ' -f1)
    if [ "$got" = "$sum" ]; then echo "play    /$f"; elif [ -n "$got" ]; then echo "image   /$f"; else echo "absent  /$f"; fi
  done
  if [ -e /$STUB ]; then echo "present /$STUB"; else echo "hidden  /$STUB"; fi
  echo "com.android.vending: $(pm path com.android.vending | head -1)"
}}
case "$1" in
  install-system_ext) install_part system_ext ;;
  install-product) install_part product ;;
  status) status ;;
  *) echo "usage: sh $0 install-system_ext|install-product|status"; exit 2 ;;
esac
"#,
        guest = GUEST_DIR,
        files = files,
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
        assert_eq!(
            decide(&VendingState::StubOnly, "x86_64", "34", true),
            PlayDecision::UnsupportedSdk
        );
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
        let s = guest_script();
        for (path, hash) in PLAY_FILES.iter() {
            assert!(s.contains(path), "script missing {}", path);
            assert!(s.contains(hash), "script missing hash for {}", path);
            assert_eq!(hash.len(), 64, "pin for {} not sha256", path);
        }
        assert!(s.contains("LicenseChecker"));
        // beta.150: slices are mounted whole; no losetup offset/size
        // semantics left to get wrong, and failures name their stage.
        assert!(s.contains("install-system_ext"));
        assert!(s.contains("install-product"));
        assert!(s.contains("FAIL["));
        assert!(!s.contains("-S "), "guest script must not use losetup -S");
        assert_ne!(PRODUCT_OFFSET, 0);
        assert_ne!(SYSTEM_EXT_OFFSET, 0);
        assert!(SLICES[0].offset + SLICES[0].size <= SLICES[1].offset);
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
    fn remount_reboot_detection() {
        assert!(remount_needs_reboot(
            "Disabling verity for /dev/block/dm-0\nNow reboot your device for settings to take effect"
        ));
        assert!(!remount_needs_reboot("remount succeeded"));
        assert!(!remount_needs_reboot(""));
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
    fn erofs_magic_check() {
        let mut head = vec![0u8; 2048];
        assert!(!erofs_magic_ok(&head));
        head[1024..1028].copy_from_slice(&[0xE2, 0xE1, 0xF5, 0xE0]);
        assert!(erofs_magic_ok(&head));
        assert!(!erofs_magic_ok(&head[..100]));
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
    fn auto_restart_state_machine_verity_resume_done() {
        // beta.151: one click — verity reboot auto-restarts and
        // resumes, verified install does one final restart.
        let mut plan = AutoRestartPlan::new();
        assert_eq!(
            plan.on_remount_needs_reboot("loop".into()).unwrap(),
            RestartDecision::AutoRestartResume
        );
        assert_eq!(plan.verity_restarts(), 1);
        assert_eq!(plan.on_install_verified(), RestartDecision::FinalRestart);
        assert_eq!(plan.on_install_verified(), RestartDecision::Done);
    }

    #[test]
    fn auto_restart_second_verity_demand_fails_not_loops() {
        let mut plan = AutoRestartPlan::new();
        assert!(plan.on_remount_needs_reboot("loop".into()).is_ok());
        let diag = verity_loop_err(
            "Disabling verity for /dev/block/dm-0\nNow reboot your device for settings to take effect",
            "enforcing",
            "locked",
            "",
        );
        let err = plan.on_remount_needs_reboot(diag).unwrap_err();
        assert!(err.starts_with("【阶段：写入】"), "got: {}", err);
        assert!(err.contains("verity"));
        // Raw diagnostics, not the same restart instruction.
        assert!(err.contains("Disabling verity for /dev/block/dm-0"));
        assert!(err.contains("ro.boot.veritymode=enforcing"));
        assert!(err.contains("ro.boot.vbmeta.device_state=locked"));
        assert!(!err.contains("请点顶部"));
    }

    #[test]
    fn classify_remount_writable_wins_over_verity_text() {
        // beta.151 loop: output repeats the disable-verity demand
        // but the overlay is already writable after guest reboot.
        let out = "Disabling verity for /dev/block/dm-0\nNow reboot your device for settings to take effect";
        assert_eq!(classify_remount(out, true), RemountOutcome::Writable);
        assert_eq!(classify_remount(out, false), RemountOutcome::NeedsGuestReboot);
        assert_eq!(classify_remount("remount succeeded", true), RemountOutcome::Writable);
        assert_eq!(classify_remount("remount failed", false), RemountOutcome::NotWritable);
        assert!(writable_probe_ok("LAIYU_WRITABLE\n"));
        assert!(!writable_probe_ok("LAIYU_READONLY\n"));
        assert!(!writable_probe_ok(""));
    }

    #[test]
    fn auto_restart_no_verity_still_final_restart_once() {
        let mut plan = AutoRestartPlan::new();
        assert_eq!(plan.on_install_verified(), RestartDecision::FinalRestart);
        assert_eq!(plan.on_install_verified(), RestartDecision::Done);
    }

    #[test]
    fn boot_timeout_is_stage_tagged() {
        let err = boot_timeout_err(BOOT_TIMEOUT_SECS);
        assert!(err.starts_with("【阶段：等待开机】"), "got: {}", err);
        assert!(err.contains("300"));
        assert_eq!(STAGE_AUTO_RESTART, "自动重启中");
        assert_eq!(STAGE_RESUME, "继续安装");
    }

    #[test]
    fn stage_err_and_tail() {
        assert_eq!(stage_err("下载", " boom \n"), "【阶段：下载】boom");
        assert_eq!(tail_lines("a\n\nb\nc\n", 2), "b\nc");
        assert_eq!(tail_lines("", 3), "");
    }
}
