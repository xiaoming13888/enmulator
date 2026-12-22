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
//! only `system.img` is extracted and pushed to the phone, where a
//! root script re-verifies every file hash before copying.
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

/// Guest install script (run as root). Verifies every file hash
/// inside system.img before copying anything; fail = nothing copied
/// for that file and a FAIL line naming the reason.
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
IMG=$W/system.img
FILES="
{files}"
STUB=product/app/LicenseChecker
die() {{ echo "FAIL: $*"; exit 1; }}
writable() {{
  remount >/dev/null 2>&1
  for p in product system_ext; do
    touch /$p/.laiyu-w 2>/dev/null && rm /$p/.laiyu-w || die "/$p 不可写（需要 Magisk Root 或 adb root + 可写系统）"
  done
}}
mount_img() {{
  [ -f "$IMG" ] || die "$IMG 不存在（system.img 未推送）"
  mkdir -p $W/product $W/system_ext
  lp=$(losetup -f -s -r -o {po} -S {ps} "$IMG") && mount -t erofs -o ro "$lp" $W/product || die "无法挂载 system.img 的 product 分区（镜像版本不对？）"
  le=$(losetup -f -s -r -o {eo} -S {es} "$IMG") && mount -t erofs -o ro "$le" $W/system_ext || {{ umount $W/product; die "无法挂载 system.img 的 system_ext 分区"; }}
}}
umount_img() {{ umount $W/product 2>/dev/null; umount $W/system_ext 2>/dev/null; }}
install() {{
  writable
  mount_img
  echo "$FILES" | while read -r f sum; do
    [ -n "$f" ] || continue
    got=$(sha256sum "$W/$f" 2>/dev/null | cut -d' ' -f1)
    [ "$got" = "$sum" ] || {{ umount_img; die "/$f 哈希不匹配（got ${{got:-nothing}}），未复制任何文件"; }}
  done || exit 1
  echo "$FILES" | while read -r f sum; do
    [ -n "$f" ] || continue
    d=/${{f%/*}}
    if [ ! -d "$d" ]; then mkdir -p "$d" && chmod 755 "$d" && chcon u:object_r:system_file:s0 "$d" || exit 1; fi
    cp "$W/$f" "/$f.new" && chown root:root "/$f.new" && chmod 644 "/$f.new" && chcon u:object_r:system_file:s0 "/$f.new" && mv "/$f.new" "/$f" || exit 1
    echo "copied /$f"
  done || {{ umount_img; die "复制失败"; }}
  umount_img
  rm -rf /$STUB && echo "hid /$STUB"
  pm enable com.android.vending >/dev/null 2>&1
  sync
  echo "OK: installed"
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
  install) install ;;
  status) status ;;
  *) echo "usage: sh $0 install|status"; exit 2 ;;
esac
"#,
        guest = GUEST_DIR,
        files = files,
        po = PRODUCT_OFFSET,
        ps = PRODUCT_SIZE,
        eo = SYSTEM_EXT_OFFSET,
        es = SYSTEM_EXT_SIZE,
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
        assert!(s.contains(&PRODUCT_OFFSET.to_string()));
        assert!(s.contains(&SYSTEM_EXT_OFFSET.to_string()));
        assert_ne!(PRODUCT_OFFSET, 0);
        assert_ne!(SYSTEM_EXT_OFFSET, 0);
    }
}
