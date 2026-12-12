#!/system/bin/sh
# Laiyu IMEI: record boot + configured identity (masked) for diagnostics.
MODDIR=${0%/*}
LOG="$MODDIR/imei.log"
{
  echo "$(date '+%Y-%m-%d %H:%M:%S') post-fs-data boot"
  IMEI=$(getprop persist.radio.imei)
  if [ -n "$IMEI" ]; then
    echo "  persist.radio.imei=****$(printf %s "$IMEI" | tail -c 4)"
  else
    echo "  persist.radio.imei=<empty> (stock modem IMEI will show)"
  fi
} >> "$LOG" 2>/dev/null
# Keep the log bounded.
if [ -f "$LOG" ] && [ "$(wc -c < "$LOG")" -gt 262144 ]; then
  tail -n 200 "$LOG" > "$LOG.tmp" && mv "$LOG.tmp" "$LOG"
fi
