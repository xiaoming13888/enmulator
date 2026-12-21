#!/usr/bin/env bash
# Build the Laiyu IMEI Magisk/Zygisk module zip.
#
# Outputs ../laiyu-imei.zip (bundled into LaiyuPhone via tauri.conf.json).
#
# Toolchain (override via environment):
#   ANDROID_NDK_HOME  NDK r26+ (default: ~/workspace/tools/android-ndk-r27d,
#                     then $HOME/Android/Sdk/ndk/*)
#   ANDROID_JAR       android.jar (default: highest platform under
#                     ~/workspace/tools/android-sdk/platforms)
#   D8                d8 binary (default: highest build-tools under
#                     ~/workspace/tools/android-sdk/build-tools)
#   JAVAC / JAVA      JDK 17+ (default: PATH)
#
# Usage: ./build.sh [--test]   (--test also runs the host JVM unit tests)
set -euo pipefail
cd "$(dirname "$0")"

SDK_ROOT="${ANDROID_SDK_ROOT:-$HOME/workspace/tools/android-sdk}"
if [ -z "${ANDROID_NDK_HOME:-}" ]; then
  for cand in "$HOME/workspace/tools/android-ndk-r27d" \
              "$HOME"/Android/Sdk/ndk/* "$SDK_ROOT"/ndk/*; do
    if [ -d "$cand/toolchains/llvm" ]; then
      ANDROID_NDK_HOME="$cand"
      break
    fi
  done
fi
: "${ANDROID_NDK_HOME:?Android NDK not found; set ANDROID_NDK_HOME}"
NDK_BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
[ -d "$NDK_BIN" ] || NDK_BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/bin"

if [ -z "${ANDROID_JAR:-}" ]; then
  ANDROID_JAR=$(ls -d "$SDK_ROOT"/platforms/android-*/android.jar 2>/dev/null | sort -V | tail -1)
fi
: "${ANDROID_JAR:?android.jar not found; set ANDROID_JAR}"

if [ -z "${D8:-}" ]; then
  D8=$(ls -d "$SDK_ROOT"/build-tools/*/d8 2>/dev/null | sort -V | tail -1)
fi
: "${D8:?d8 not found; set D8}"

JAVAC="${JAVAC:-javac}"
JAVA="${JAVA:-java}"
API=26

echo "NDK:         $ANDROID_NDK_HOME"
echo "android.jar: $ANDROID_JAR"
echo "d8:          $D8"
"$NDK_BIN/clang++" --version | head -1

rm -rf out
mkdir -p out/classes out/dex out/stage/zygisk

# --- Java hook dex ---
"$JAVAC" -source 8 -target 8 -Xlint:-options \
  -bootclasspath "$ANDROID_JAR" \
  -d out/classes \
  java/com/laiyu/imei/ImeiLogic.java \
  java/com/laiyu/imei/ImeiHook.java
"$D8" --min-api "$API" --output out/dex \
  out/classes/com/laiyu/imei/ImeiLogic.class \
  'out/classes/com/laiyu/imei/ImeiHook.class' \
  'out/classes/com/laiyu/imei/ImeiHook$1.class' \
  'out/classes/com/laiyu/imei/ImeiHook$WrapperBinder.class' \
  'out/classes/com/laiyu/imei/ImeiHook$MethodInfo.class' \
  'out/classes/com/laiyu/imei/ImeiHook$SlotResult.class'
cp out/dex/classes.dex out/stage/hook.dex

# --- Native Zygisk libraries (x86_64 primary, arm64-v8a) ---
build_so() {
  local triple="$1" abi="$2"
  "$NDK_BIN/${triple}${API}-clang++" \
    -O2 -fPIC -shared -std=c++17 -static-libstdc++ \
    -fno-exceptions -fno-rtti \
    -Wall -Wextra \
    -I jni jni/main.cpp \
    -llog \
    -o "out/stage/zygisk/${abi}.so"
  # beta.142: zygote cannot resolve the NDK libc++_shared.so (not a
  # system library); a DT_NEEDED on it makes Zygisk dlopen fail
  # silently and the module never injects. Static-link libc++ and
  # fail the build if the dependency ever comes back.
  if "$NDK_BIN/llvm-readelf" -d "out/stage/zygisk/${abi}.so" | grep -q 'libc++_shared'; then
    echo "ERROR: zygisk/${abi}.so depends on libc++_shared.so" >&2; exit 1
  fi
  "$NDK_BIN/llvm-strip" "out/stage/zygisk/${abi}.so"
  echo "built zygisk/${abi}.so"
}
build_so x86_64-linux-android x86_64
build_so aarch64-linux-android arm64-v8a

# --- Assemble module zip (deterministic: sorted names, fixed date) ---
cp module/module.prop module/customize.sh module/post-fs-data.sh \
   module/service.sh out/stage/
mkdir -p out/stage/META-INF/com/google/android
cp module/META-INF/com/google/android/update-binary \
   module/META-INF/com/google/android/updater-script \
   out/stage/META-INF/com/google/android/

python3 - <<'PY'
import os, zipfile
stage = "out/stage"
out = "../laiyu-imei.zip"
names = []
for root, _dirs, files in os.walk(stage):
    for f in files:
        names.append(os.path.relpath(os.path.join(root, f), stage))
names.sort()
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for name in names:
        info = zipfile.ZipInfo(name, date_time=(2026, 12, 12, 0, 0, 0))
        info.external_attr = 0o644 << 16
        if name.endswith(".sh") or name.endswith("update-binary"):
            info.external_attr = 0o755 << 16
        with open(os.path.join(stage, name), "rb") as fh:
            z.writestr(info, fh.read())
print("wrote", out)
for name in names:
    print(" ", name)
PY
sha256sum ../laiyu-imei.zip
ls -l ../laiyu-imei.zip

if [ "${1:-}" = "--test" ]; then
  mkdir -p out/test-classes
  "$JAVAC" -d out/test-classes \
    java/com/laiyu/imei/ImeiLogic.java \
    java-test/com/laiyu/imei/ImeiLogicTest.java
  "$JAVA" -cp out/test-classes com.laiyu.imei.ImeiLogicTest
fi
