# Third-party notices

LaiyuPhone (this fork of enmulator) is licensed under GPL-3.0
(see `LICENSE`). The following third-party components are bundled
as separate assets and keep their own licenses:

## Magisk (`src-tauri/rootAVD/Magisk.zip`)

- Magisk v26.4 (the Magisk app APK, also used as the flashable zip),
  © John "topjohnwu" Wu and Magisk contributors.
- License: GPL-3.0. Source: https://github.com/topjohnwu/Magisk
- Note: Android 15+ Zygisk needs Magisk 27+; see
  `src-tauri/imei-module/README.md`.

## rootAVD (`src-tauri/rootAVD/rootAVD.sh`, `rootAVD.bat`)

- rootAVD by NewBit (xda-developers), script to root Android Studio
  AVDs with Magisk by patching `ramdisk.img`.
- License: GPL-3.0 (see `src-tauri/rootAVD/LICENSE`).
- Upstream: https://gitlab.com/newbit/rootAVD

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
