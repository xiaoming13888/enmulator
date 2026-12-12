# Third-party notices

LaiyuPhone (this fork of enmulator) is licensed under GPL-3.0
(see `LICENSE`). The following third-party components are bundled
as separate assets and keep their own licenses:

## Magisk (`src-tauri/magisk/Magisk-v30.6.apk`)

- Magisk v30.6 (official release asset `Magisk-v30.6.apk` from
  topjohnwu/Magisk, SHA-256
  `f1ffc3c9a5614c251ba6bada308163acc3c3d844cf01d33f55a8bc151adc34ce`),
  © John "topjohnwu" Wu and Magisk contributors.
- License: GPL-3.0. Source: https://github.com/topjohnwu/Magisk
- LaiyuPhone extracts Magisk's official patch assets
  (`boot_patch.sh`, `util_functions.sh`, `magisk`, `magiskinit`,
  `magiskboot`, `init-ld`, `busybox`, `stub.apk`) from this APK at
  runtime and runs `boot_patch.sh` headlessly inside the running
  guest against a fake boot image wrapping a copy of the stock
  ramdisk. The patched ramdisk is stored per device; the shared
  system image is never modified. The same APK is installed as the
  Magisk app, so core and app are both 30.6.
- The fake-boot-image approach follows the method documented by
  rootAVD (NewBit, GPL-3.0, https://gitlab.com/newbit/rootAVD) for
  Magisk >= 26.x; rootAVD's scripts are no longer bundled.

## NoHello (`src-tauri/NoHello.zip`)

- Zygisk NoHello v0.0.7 by mhmrdd, a Zygisk module to hide root.
- License: MIT (per the README inside the zip).
- Upstream: https://github.com/MhmRdd/NoHello

## Laiyu IMEI module (`src-tauri/laiyu-imei.zip`, source in `src-tauri/imei-module/`)

- Written for this fork; GPL-3.0.
- `jni/zygisk.hpp` is the Zygisk API v4 header from
  topjohnwu/zygisk-module-sample, © John Wu, license 0BSD.
- `module/META-INF/com/google/android/update-binary` is Magisk's
  `module_installer.sh`, GPL-3.0, © John Wu / Magisk contributors.
