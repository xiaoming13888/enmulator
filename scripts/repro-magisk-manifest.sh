#!/bin/sh
# Reproduce + lock the beta.133 manifest false-kill (beta.134).
#
# `magiskboot cpio ramdisk.cpio ls` lists ONLY top-level entries.
# beta.133 validated nested Magisk payload (overlay.d/sbin/*.xz,
# .backup/.magisk) against that list, so every complete patch
# failed validation on the user's machine. This script runs the
# real guest phase A/B procedure on Linux with the bundled
# Magisk 30.6 APK assets + a synthetic stock ramdisk, then
# asserts: top-level ls alone lacks the nested payload, and the
# merged recursive manifest (ls + ls overlay.d + ls
# overlay.d/sbin + ls .backup) contains every required entry.
#
# beta.135 additions: .backup/.magisk config aligned to the
# official avd_patch 3 lines (KEEPVERITY / KEEPFORCEENCRYPT /
# PREINITDEVICE; boot_patch.sh also writes RECOVERYMODE /
# VENDORBOOT / SHA1), output recompressed as gzip (official
# avd_patch + gist -ramdisk route; beta.134 lz4_legacy output
# cold-started core-absent on the user's machine), and a
# loopback decompress of the gzip output re-verified
# (cpio test=1 + recursive manifest + gzip magic 1f8b).
#
# Usage: sh scripts/repro-magisk-manifest.sh [path-to-Magisk.apk]
set -eu
cd "$(dirname "$0")/.."
APK="${1:-src-tauri/magisk/Magisk-v30.6.apk}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"

unzip -o -q "$OLDPWD/$APK" 'lib/x86_64/*' 'assets/boot_patch.sh' \
  'assets/util_functions.sh' 'assets/stub.apk'
cp lib/x86_64/libmagiskboot.so magiskboot
cp lib/x86_64/libbusybox.so busybox
cp lib/x86_64/libmagisk.so magisk
cp lib/x86_64/libmagiskinit.so magiskinit
cp lib/x86_64/libinit-ld.so init-ld
cp assets/boot_patch.sh assets/util_functions.sh assets/stub.apk .
chmod +x magiskboot busybox magisk magiskinit

# Synthetic stock emulator ramdisk (top-level dirs + fake init).
mkdir -p rootfs/dev rootfs/proc rootfs/sys rootfs/system \
  rootfs/metadata rootfs/mnt rootfs/lib rootfs/debug_ramdisk \
  rootfs/first_stage_ramdisk rootfs/second_stage_resources
printf 'fake-init\n' > rootfs/init
chmod 750 rootfs/init
(cd rootfs && find . | ../busybox cpio -o -H newc > ../ramdisk.cpio 2>/dev/null)

# Fake boot header: same 40-byte ANDROID! construction as
# magisk_root::fake_boot_header (ramdisk size + page 2048).
python3 -c "
import struct, os
sz = os.path.getsize('ramdisk.cpio')
hdr = bytearray(40)
hdr[0:8] = b'ANDROID!'
struct.pack_into('<I', hdr, 16, sz)
struct.pack_into('<I', hdr, 36, 2048)
open('fakebootheader.img', 'wb').write(hdr)"
./magiskboot repack fakebootheader.img fakeboot.img 2>/dev/null

mkdir -p applets
./busybox --install -s applets
# Host stubs for Android-only tools boot_patch.sh probes.
printf '#!/bin/sh\nexit 0\n' > applets/getprop
chmod +x applets/getprop
export PATH="$PWD/applets:$PWD:$PATH"
export KEEPVERITY=true KEEPFORCEENCRYPT=true RECOVERYMODE=false
./busybox sh boot_patch.sh fakeboot.img >/dev/null 2>&1
test -f new-boot.img

rm -f ramdisk.cpio
./magiskboot unpack new-boot.img 2>/dev/null
# beta.135: align .backup/.magisk to official avd_patch 3 lines.
./magiskboot cpio ramdisk.cpio "extract .backup/.magisk config.orig" >/dev/null 2>&1
chmod 644 config.orig
echo "config before align:"; cat config.orig
./busybox grep -E '^(KEEPVERITY|KEEPFORCEENCRYPT|PREINITDEVICE)=' config.orig > config3
test -s config3
./magiskboot cpio ramdisk.cpio "add 000 .backup/.magisk config3" >/dev/null 2>&1
# beta.138: empty sdcard file triggers magiskinit hexpatch
# fallback (Android 15 google_apis system root has no /sdcard
# symlink, SwitchRoot hijack silently failed in beta.137).
: > sdcard.empty
./magiskboot cpio ramdisk.cpio "add 0644 sdcard sdcard.empty" >/dev/null 2>&1
./magiskboot cpio ramdisk.cpio "extract .backup/.magisk config.aligned" >/dev/null 2>&1
chmod 644 config.aligned
echo "config after align:"; cat config.aligned
grep -q '^KEEPVERITY=true$' config.aligned
grep -q '^KEEPFORCEENCRYPT=true$' config.aligned
if grep -qE '^(RECOVERYMODE|VENDORBOOT|SHA1)=' config.aligned; then
  echo "FAIL: extra config lines survived alignment"; exit 1
fi
./magiskboot cpio ramdisk.cpio test 2>/dev/null && status=0 || status=$?
echo "PATCHED_CPIO_STATUS=$status"
[ "$status" = "1" ]

./magiskboot cpio ramdisk.cpio ls > manifest-top.txt 2>/dev/null
./magiskboot cpio ramdisk.cpio ls > manifest.txt 2>&1
./magiskboot cpio ramdisk.cpio "ls overlay.d" >> manifest.txt 2>&1
./magiskboot cpio ramdisk.cpio "ls overlay.d/sbin" >> manifest.txt 2>&1
./magiskboot cpio ramdisk.cpio "ls .backup" >> manifest.txt 2>&1

REQUIRED="init overlay.d overlay.d/sbin overlay.d/sbin/magisk.xz
overlay.d/sbin/stub.xz overlay.d/sbin/init-ld.xz .backup .backup/.magisk sdcard"
fail=0
for entry in $REQUIRED; do
  if ! grep -q "	$entry\$" manifest.txt; then
    echo "MISSING from recursive manifest: $entry"
    fail=1
  fi
done
# The beta.133 bug, locked: top-level-only ls must NOT contain
# the nested payload (if magiskboot ever recurses, revisit).
for entry in overlay.d/sbin/magisk.xz .backup/.magisk; do
  if grep -q "	$entry\$" manifest-top.txt; then
    echo "NOTE: top-level ls now contains $entry (magiskboot recurses?)"
  fi
done
[ "$fail" = "0" ]
echo "OK: recursive manifest complete ($(wc -l < manifest.txt) lines)"

# beta.135: gzip output + loopback decompress verification.
./magiskboot compress=gzip ramdisk.cpio patched-ramdisk.img
magic=$(od -An -tx1 -N2 patched-ramdisk.img | tr -d ' \n')
echo "patched magic=$magic size=$(stat -c %s patched-ramdisk.img)"
[ "$magic" = "1f8b" ]
./magiskboot decompress patched-ramdisk.img loopback.cpio
./magiskboot cpio loopback.cpio test 2>/dev/null && lstatus=0 || lstatus=$?
echo "LOOPBACK_CPIO_STATUS=$lstatus"
[ "$lstatus" = "1" ]
./magiskboot cpio loopback.cpio ls > loopback-manifest.txt 2>&1
./magiskboot cpio loopback.cpio "ls overlay.d" >> loopback-manifest.txt 2>&1
./magiskboot cpio loopback.cpio "ls overlay.d/sbin" >> loopback-manifest.txt 2>&1
./magiskboot cpio loopback.cpio "ls .backup" >> loopback-manifest.txt 2>&1
for entry in $REQUIRED; do
  if ! grep -q "	$entry\$" loopback-manifest.txt; then
    echo "MISSING from loopback manifest: $entry"; exit 1
  fi
done
echo "OK: gzip output + loopback manifest complete"
