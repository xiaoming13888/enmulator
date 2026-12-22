#!/system/bin/sh
# Laiyu IMEI: record boot + configured identity (masked) for diagnostics.
MODDIR=${0%/*}
LOG="$MODDIR/imei.log"
IDENTITY="$MODDIR/identity.txt"
IMEI=$(getprop persist.radio.imei)
# beta.144: identity.txt is what the root companion serves to the
# hook (com.android.phone cannot read persist.radio.* itself).
# LaiyuPhone rewrites it on every identity apply; seed it from the
# properties at boot only when it is missing/empty, so a sync'd
# identity.txt is never reverted by a property store that lost its
# last write to an abrupt power-off.
if [ -n "$IMEI" ] && ! grep -q '^imei=.' "$IDENTITY" 2>/dev/null; then
  {
    echo "imei=$IMEI"
    echo "imei2=$(getprop persist.radio.imei2)"
    echo "meid=$(getprop persist.radio.meid)"
    echo "phone=$(getprop gsm.sim.phone_number)"
    echo "operator_name=$(getprop gsm.sim.operator.alpha)"
    echo "sim_serial=$(getprop gsm.sim.serial)"
  } > "$IDENTITY" 2>/dev/null
  chmod 0644 "$IDENTITY" 2>/dev/null
  sync
fi
{
  echo "$(date '+%Y-%m-%d %H:%M:%S') post-fs-data boot"
  if [ -n "$IMEI" ]; then
    echo "  persist.radio.imei=****$(printf %s "$IMEI" | tail -c 4)"
  else
    echo "  persist.radio.imei=<empty> (stock modem IMEI will show)"
  fi
  if grep -q '^imei=.' "$IDENTITY" 2>/dev/null; then
    FILE_IMEI=$(sed -n 's/^imei=//p' "$IDENTITY" | head -1)
    echo "  identity.txt imei=****$(printf %s "$FILE_IMEI" | tail -c 4)"
  else
    echo "  identity.txt=<missing/empty>"
  fi
} >> "$LOG" 2>/dev/null
# Keep the log bounded.
if [ -f "$LOG" ] && [ "$(wc -c < "$LOG")" -gt 262144 ]; then
  tail -n 200 "$LOG" > "$LOG.tmp" && mv "$LOG.tmp" "$LOG"
fi
