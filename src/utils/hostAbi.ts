/**
 * Host-ABI helpers for the create wizard.
 *
 * The Android emulator cannot run an arm64 system image on an x86_64 host
 * (QEMU panics immediately) — and an x86_64 image does not run on ARM
 * hosts. The wizard used to default to whatever ABI sorted first
 * alphabetically, which is arm64-v8a whenever both are installed, so a
 * Windows x86_64 user would silently create an AVD that can never boot.
 * These pure helpers pick/filter by what the host can run; they are unit
 * tested by scripts/test-host-abi.mjs.
 */

/** ABIs the emulator can run on the given host arch (std::env::consts::ARCH). */
export function hostCompatibleAbis(hostArch: string): string[] {
  switch (hostArch) {
    case 'x86_64':
      return ['x86_64', 'x86'];
    case 'aarch64':
      return ['arm64-v8a', 'armeabi-v7a'];
    case 'arm':
      return ['armeabi-v7a', 'arm64-v8a'];
    default:
      return [];
  }
}

/**
 * Keep only the ABIs the host can run. If none of the offered ABIs is
 * runnable on this host (or the host arch is unknown), return the list
 * unchanged so the user can still pick — the backend rejects unrunnable
 * ABIs at create time with a clear message.
 */
export function filterHostAbis(abis: string[], hostArch: string): string[] {
  const allowed = hostCompatibleAbis(hostArch);
  if (allowed.length === 0) return abis;
  const kept = abis.filter((a) => allowed.includes(a));
  return kept.length > 0 ? kept : abis;
}

/**
 * Preferred ABI from a list of available ABIs for this host: the first
 * host-compatible ABI in host preference order, falling back to the
 * host-independent preference (x86_64 first) and then the first entry.
 */
export function pickPreferredAbi(abis: string[], hostArch: string): string {
  if (abis.length === 0) return '';
  const allowed = hostCompatibleAbis(hostArch);
  for (const a of allowed) {
    if (abis.includes(a)) return a;
  }
  if (abis.includes('x86_64')) return 'x86_64';
  return abis[0];
}
