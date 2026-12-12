#!/system/bin/sh
# Laiyu IMEI: after boot completes, record telephony service state.
MODDIR=${0%/*}
LOG="$MODDIR/imei.log"
(
  i=0
  while [ "$(getprop sys.boot_completed)" != "1" ] && [ $i -lt 120 ]; do
    sleep 2
    i=$((i + 1))
  done
  {
    echo "$(date '+%Y-%m-%d %H:%M:%S') boot_completed=$(getprop sys.boot_completed)"
    echo "  iphonesubinfo: $(service check iphonesubinfo 2>/dev/null)"
    echo "  phone: $(service check phone 2>/dev/null)"
  } >> "$LOG" 2>/dev/null
) &
