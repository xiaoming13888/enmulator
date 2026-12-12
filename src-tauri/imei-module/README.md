# Laiyu IMEI module (Magisk / Zygisk)

Makes Settings → About phone (and privileged apps) report each virtual
phone's **own** custom IMEI instead of the Android emulator modem's
hardcoded `867400022047199`.

## Why this layer

Evidence (AOSP):

- Settings' IMEI preference (`ImeiInfoPreferenceController`) reads
  `TelephonyManager.getImei(slot)` / `getPrimaryImei()` / `getMeid(slot)`.
- `TelephonyManager.getImei(slot)` crosses binder to com.android.phone:
  `IPhoneSubInfo.getImeiForSubscriber` (service `iphonesubinfo`);
  `getPrimaryImei`/`getDeviceId` use `ITelephony` (service `phone`).
- The phone process asks the radio HAL / modem simulator, which
  hardcodes its IMEI and ignores `persist.radio.imei`
  (upstream TODO b/263188546). Writing the property alone can never
  change what Settings shows.

Alternatives evaluated:

- **LSPosed Java module** — works, but needs the whole LSPosed
  framework installed and module scope configured (config-DB surgery
  to automate), a much larger moving part for one value.
- **Pine ART hooking** — arm/thumb only, no x86_64; the emulator's
  primary ABI is x86_64.
- **LSPlant + inline hooker in a Zygisk module** — ART-internal
  hooking, LGPL + extra native deps, fragile to ship untested.
- **Patching framework.jar / TeleServices.apk** — build-specific,
  signature/priv-app breakage.
- **Binder reply interception (chosen)** — a small Zygisk native
  library loads a pure-Java dex into selected processes; the dex wraps
  the `iphonesubinfo`/`phone` binders and rewrites only the
  IMEI/MEID/line-1-number String replies. No ART internals, no
  framework patching, x86_64 + arm64 from the same code.

## How it works

1. Zygisk (API v4, Magisk 26+) loads `zygisk/<abi>.so` into app
   processes. Only target processes are injected: system-uid
   processes (Settings, phone, SystemUI, ...) plus dialer/telecom/
   telephony-provider/shell prefixes; denylisted processes are never
   touched. `persist.laiyu.imei.scope=all` injects everywhere.
2. In `preAppSpecialize` the module reads `hook.dex` from its module
   dir; in `postAppSpecialize` it loads it with
   `InMemoryDexClassLoader` and calls `ImeiHook.init(processName)`.
3. `ImeiHook` wraps the telephony binders:
   - in **com.android.phone** it re-publishes wrapped binders via
     `ServiceManager.addService` (server side — every client,
     including `service call`, sees the custom value), and
   - in **client processes** it replaces the `ServiceManager.sCache`
     entries (covers already-cached binders and refused re-publish).
4. Transaction codes are discovered at runtime from the AIDL Stub
   `TRANSACTION_*` fields and classified by method name — no
   per-Android-version code table.
5. On each intercepted call the custom values are read fresh from
   properties via JNI `__system_property_get`:
   `persist.radio.imei`, `persist.radio.imei2`, `persist.radio.meid`,
   `gsm.sim.phone_number`. Only a valid 15-digit Luhn IMEI replaces
   the stock value; anything else passes through untouched. Slot ≥ 1
   is only rewritten when the modem reported a value (no phantom
   second SIM). IMEI SV / software version is never touched — the
   identity carries no SV, so the stock SV (01) stays.
6. Fail-open everywhere: reflection/binder failures log to logcat
   (tag `LaiyuImei`) and leave stock behaviour. Injection events for
   Settings/phone/SystemUI are appended by the root companion to
   `/data/adb/modules/laiyu_imei/imei.log` (masked values only).

## User flow

1. Start the phone, then click LaiyuPhone "Magisk Root" **while it
   is running** (this is also the route for Play Store images,
   where `adb root` is refused). It patches a copy of the stock
   ramdisk inside the guest with the bundled Magisk 30.6 official
   `boot_patch.sh` (fake boot image), stores the patched ramdisk
   per device, cold-starts with `-ramdisk`, and verifies
   `su -c 'magisk -v'` = 30.6 plus Zygisk. Core and app are both
   30.6 — never update Magisk inside the app. Root applies only to
   this phone and only when started from LaiyuPhone; external
   launches (Android Studio) boot stock and have no root. The
   shared system image is never modified.
2. In LaiyuPhone's identity panel, set the IMEI and "应用身份"
   (writes `persist.radio.imei`), then "安装/更新 IMEI 模块"
   (enables Zygisk in the Magisk DB, pushes the bundled
   `laiyu-imei.zip`, runs `magisk --install-module`, verifies the
   staged `module.prop`).
3. **Reboot the phone** (stop/start in LaiyuPhone or reboot inside).
   Zygisk injection and Magisk's `modules_update` merge happen at
   boot. Installing/updating the module or toggling Zygisk always
   needs this reboot.
4. Check Settings → About phone. Afterwards, changing the IMEI only
   needs "应用身份" again (property is read per call; reopen the
   About page) — no module reinstall, no reboot.

Manual steps that remain: the reboot after module install.
Everything else is automated from LaiyuPhone.

## Diagnostics

```sh
adb shell getprop persist.radio.imei
adb shell su -c 'magisk -v'
adb shell su -c 'magisk --sqlite "SELECT value FROM settings WHERE key='\''zygisk'\''"'
adb shell su -c 'cat /data/adb/modules/laiyu_imei/module.prop'
adb shell su -c 'cat /data/adb/modules/laiyu_imei/imei.log'
adb logcat -s LaiyuImei
adb shell service call iphonesubinfo 1   # may bypass client intercept
```

Healthy log after reboot: `inject com.android.phone`,
`inject com.android.settings`, then `rewrite ... custom=****1234`
when About phone is opened. `pass-through ... no valid custom value`
means the property is empty/invalid. No `inject` lines means Zygisk
is off, the module is disabled/denylisted, or Magisk is too old for
the Android version.

## Build

```sh
./build.sh --test   # writes ../laiyu-imei.zip, runs host unit tests
```

Needs Android NDK r26+, an `android.jar`, `d8`, JDK 17+. The built
zip is committed and bundled into LaiyuPhone via `tauri.conf.json`
resources (`laiyu-imei.zip`), alongside the already-bundled
`magisk/Magisk-v30.6.apk` and `NoHello.zip`.

## Licenses

- This module: GPL-3.0 (same as the LaiyuPhone/enmulator fork).
- `jni/zygisk.hpp`: 0BSD, © John "topjohnwu" Wu
  (topjohnwu/zygisk-module-sample, API v4 header).
- `module/META-INF/.../update-binary`: Magisk's `module_installer.sh`,
  GPL-3.0, © John Wu / Magisk contributors.
- No LSPosed/Pine/LSPlant code is included.
