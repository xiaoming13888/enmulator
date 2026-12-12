# Laiyu IMEI module installer (Magisk).
# Ships Zygisk libraries for x86_64 (emulator primary) and arm64-v8a.
# 32-bit processes simply do not load the module.

ui_print "- Laiyu IMEI v1.0.0"
ui_print "- Custom per-phone IMEI from persist.radio.imei"
ui_print "- Device platform: $ARCH"

case "$ARCH" in
  x64|arm64)
    ;;
  *)
    abort "! Unsupported platform: $ARCH (need x86_64 or arm64)"
    ;;
esac

if [ "$MAGISK_VER_CODE" -lt 26000 ]; then
  abort "! Magisk 26.0+ required (found $MAGISK_VER)"
fi

set_perm_recursive "$MODPATH" 0 0 0755 0644
set_perm "$MODPATH/zygisk/x86_64.so" 0 0 0644
set_perm "$MODPATH/zygisk/arm64-v8a.so" 0 0 0644
set_perm "$MODPATH/hook.dex" 0 0 0644

ui_print "- Installed. Enable Zygisk in Magisk and REBOOT."
ui_print "- Then set the IMEI in LaiyuPhone and check Settings > About phone."
