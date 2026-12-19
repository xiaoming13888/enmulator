import { useState, useEffect, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { filterHostAbis, pickPreferredAbi } from '../utils/hostAbi';

interface SystemImage {
  api_level: number;
  abi: string;
  tag: string;
  description: string;
}

interface FingerprintProfile {
  name: string;
  brand: string;
  model: string;
  manufacturer: string;
  device: string;
  fingerprint: string;
  dpi: number;
  resolution_w: number;
  resolution_h: number;
  // Android API level derived from the fingerprint's release
  // (e.g. release "14" → 34). Set by the backend when listing profiles.
  api_level?: number;
  // Identity / SIM — optional, filled in by the user or left empty
  imei?: string;
  imei2?: string;
  meid?: string;
  phone_number?: string;
  sim_operator?: string;
  sim_operator_name?: string;
  sim_country?: string;
  sim_serial?: string;
}

interface CreateWizardProps {
  isOpen: boolean;
  onClose: () => void;
  onCreated: () => void;
}

const STEPS = ['手机配置', '系统镜像'];

export default function CreateWizard({ isOpen, onClose, onCreated }: CreateWizardProps) {
  // ── Step tracking ──
  const [step, setStep] = useState(0);

  // ── Step 0: Name + Fingerprint Profile (merged) ──
  const [name, setName] = useState('');
  const [profiles, setProfiles] = useState<FingerprintProfile[]>([]);
  const [selectedProfile, setSelectedProfile] = useState('');
  const [showNewProfileForm, setShowNewProfileForm] = useState(false);
  // New profile form fields
  const [newProfile, setNewProfile] = useState<FingerprintProfile>({
    name: '',
    brand: '',
    model: '',
    manufacturer: '',
    device: '',
    fingerprint: '',
    dpi: 420,
    resolution_w: 1080,
    resolution_h: 1920,
    imei: '',
    imei2: '',
    meid: '',
    phone_number: '',
    sim_operator: '',
    sim_operator_name: '',
    sim_country: '',
    sim_serial: '',
  });

  // ── Step 1: System Image ──
  const [images, setImages] = useState<SystemImage[]>([]);
  const [apiLevel, setApiLevel] = useState<number | null>(null);
  const [abi, setAbi] = useState('');
  const [tag, setTag] = useState('');
  // Host CPU arch ("x86_64" / "aarch64") from the backend; the wizard only
  // offers — and defaults to — ABIs the local emulator can actually run.
  const [hostArch, setHostArch] = useState('');
  const [hardwareKeyboard, setHardwareKeyboard] = useState(true);
  // Data partition capacity (beta.141): default 10G exceeded the
  // target disk free space for Delta_Device and first boot failed.
  const [capacityGb, setCapacityGb] = useState<number>(10);
  const [customCapacity, setCustomCapacity] = useState('');
  const [diskFree, setDiskFree] = useState<{ path: string; free_bytes: number | null } | null>(null);

  // ── UI state ──
  const [loading, setLoading] = useState(false);
  const [creating, setCreating] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState('');
  const [statusMsg, setStatusMsg] = useState('');

  // ── Download progress ──
  const [downloadLines, setDownloadLines] = useState<string[]>([]);
  const [downloadPercent, setDownloadPercent] = useState<number | null>(null);
  const unlistenRef = useRef<UnlistenFn | null>(null);

  // ── Fetch data when wizard opens ──
  useEffect(() => {
    if (!isOpen) return;
    setError('');
    setStatusMsg('');
    setStep(0);
    setShowNewProfileForm(false);
    setSelectedProfile('');
    setLoading(true);
    setDownloadLines([]);
    setDownloadPercent(null);
    // Clean up any lingering event listener
    if (unlistenRef.current) {
      unlistenRef.current();
      unlistenRef.current = null;
    }

    // Generate random device name
    const adjectives = ['Alpha', 'Beta', 'Delta', 'Gamma', 'Neo', 'Optima', 'Prime', 'Quantum', 'Swift', 'Ultra'];
    const nouns = ['Device', 'Emu', 'Instance', 'Lab', 'Node', 'Runner', 'Sandbox', 'Station', 'Test', 'VM'];
    const rand = (arr: string[]) => arr[Math.floor(Math.random() * arr.length)];
    setName(`${rand(adjectives)}_${rand(nouns)}`);

    Promise.all([
      invoke<SystemImage[]>('list_available_images_cmd'),
      invoke<FingerprintProfile[]>('list_profiles').catch(() => [] as FingerprintProfile[]),
      invoke<string>('get_host_arch').catch(() => ''),
      invoke<{ path: string; free_bytes: number | null }>('get_devices_disk_free').catch(() => null),
    ])
      .then(([imgs, fpProfiles, arch, free]) => {
        setDiskFree(free);
        setImages(imgs);
        setProfiles(fpProfiles || []);
        setHostArch(arch);
        if (imgs.length > 0) {
          // Prefer a host-runnable ABI (x86_64 on an x86_64 PC) with the
          // google_apis variant, highest API first. Blindly taking the
          // first image would pick arm64-v8a whenever both ABIs are
          // installed — an AVD that panics the moment it is started.
          const preferredAbi = pickPreferredAbi(
            [...new Set(imgs.map((i) => i.abi))],
            arch,
          );
          const preferred = imgs.find(i => i.tag === 'google_apis' && i.abi === preferredAbi)
            || imgs.find(i => i.abi === preferredAbi)
            || imgs.find(i => i.tag === 'google_apis')
            || imgs.find(i => i.abi === 'x86_64')
            || imgs[0];
          setApiLevel(preferred.api_level);
          setAbi(preferred.abi);
          setTag(preferred.tag);
        }
      })
      .catch((e: any) => setError(e?.message ?? String(e)))
      .finally(() => setLoading(false));
  }, [isOpen]);

  // ── Derived: unique API levels, ABIs, tags ──
  const apiLevels = useMemo(() => {
    const levels = [...new Set(images.map((img) => img.api_level))];
    levels.sort((a, b) => b - a);
    return levels;
  }, [images]);

  const abis = useMemo(() => {
    if (apiLevel === null) return [];
    const list = [...new Set(
      images.filter((img) => img.api_level === apiLevel).map((img) => img.abi)
    )];
    // Only offer ABIs the host emulator can run (x86_64 on an x86_64 PC);
    // an arm64 entry would create an AVD that panics at start. Falls back
    // to the full list when nothing matches (backend rejects it at create).
    const runnable = filterHostAbis(list, hostArch);
    // x86_64 first
    runnable.sort((a, b) => {
      if (a === 'x86_64') return -1;
      if (b === 'x86_64') return 1;
      return a.localeCompare(b);
    });
    return runnable;
  }, [images, apiLevel, hostArch]);

  const tags = useMemo(() => {
    if (apiLevel === null || !abi) return [];
    const list = [...new Set(
      images.filter((img) => img.api_level === apiLevel && img.abi === abi).map((img) => img.tag)
    )];
    // google_apis first
    list.sort((a, b) => {
      if (a === 'google_apis') return -1;
      if (b === 'google_apis') return 1;
      return a.localeCompare(b);
    });
    return list;
  }, [images, apiLevel, abi]);

  const currentDescription = useMemo(() => {
    if (apiLevel === null || !abi || !tag) return '';
    const img = images.find(
      (i) => i.api_level === apiLevel && i.abi === abi && i.tag === tag
    );
    return img?.description ?? '';
  }, [images, apiLevel, abi, tag]);

  // ── Handlers ──
  const handleApiChange = (level: number) => {
    setApiLevel(level);
    const matching = images.filter((img) => img.api_level === level);
    if (matching.length > 0) {
      // Prefer an ABI the host emulator can run instead of taking the
      // first image in list order: with both ABIs installed the list
      // starts with arm64-v8a alphabetically, and an arm64 AVD on an
      // x86_64 PC panics the moment it is started (Gamma_Instance).
      const abiList = [...new Set(matching.map((img) => img.abi))];
      const preferredAbi = pickPreferredAbi(abiList, hostArch);
      setAbi(preferredAbi);
      const tagMatches = matching.filter((img) => img.abi === preferredAbi);
      const preferredTag = tagMatches.find((img) => img.tag === 'google_apis')?.tag
        ?? (tagMatches.length > 0 ? tagMatches[0].tag : '');
      setTag(preferredTag);
    } else {
      setAbi('');
      setTag('');
    }
  };

  const handleAbiChange = (newAbi: string) => {
    setAbi(newAbi);
    const matching = images.filter(
      (img) => img.api_level === apiLevel && img.abi === newAbi
    );
    setTag(matching.length > 0 ? matching[0].tag : '');
  };

  // Selecting a phone config also selects its Android version: the backend
  // overrides the image API from the profile's fingerprint when creating.
  // If the step-1 dropdowns stayed on the old API, the download step would
  // install one package while the create step asks avdmanager for another —
  // and create fails with "Package path is not valid" even though the
  // picked image is installed. Syncing here keeps both steps on the same API.
  const handleProfileSelect = (p: FingerprintProfile) => {
    setSelectedProfile(p.name);
    setShowNewProfileForm(false);
    if (p.api_level != null) {
      handleApiChange(p.api_level);
    }
  };

  const handleNewProfileChange = (field: keyof FingerprintProfile, value: string | number) => {
    setNewProfile((prev) => ({ ...prev, [field]: value }));
  };

  const handleSaveNewProfile = async () => {
    if (!newProfile.name.trim() || !newProfile.brand.trim() || !newProfile.model.trim()) {
      setError('配置名称、品牌和型号为必填项');
      return;
    }
    setError('');
    try {
      const saved = await invoke<FingerprintProfile>('create_profile', { profile: newProfile });
      setProfiles((prev) => [...prev, saved]);
      setSelectedProfile(saved.name);
      setShowNewProfileForm(false);
      // Reset form
      setNewProfile({
        name: '',
        brand: '',
        model: '',
        manufacturer: '',
        device: '',
        fingerprint: '',
        dpi: 420,
        resolution_w: 1080,
        resolution_h: 1920,
        imei: '',
        imei2: '',
        meid: '',
        phone_number: '',
        sim_operator: '',
        sim_operator_name: '',
        sim_country: '',
        sim_serial: '',
      });
    } catch (e: any) {
      setError(e?.message ?? String(e));
    }
  };

  const handleDeleteProfile = async (profileName: string) => {
    try {
      await invoke('delete_profile', { name: profileName });
      setProfiles((prev) => prev.filter((p) => p.name !== profileName));
      if (selectedProfile === profileName) {
        setSelectedProfile('');
      }
    } catch (e: any) {
      setError(e?.message ?? String(e));
    }
  };

  // ── Final create ──
  const handleCreate = async () => {
    if (!name.trim()) {
      setError('手机名称为必填项');
      return;
    }
    if (apiLevel === null || !abi || !tag) {
      setError('请选择完整的系统镜像（API、ABI 和变体）');
      return;
    }
    const effectiveCapacityGb = customCapacity.trim()
      ? parseFloat(customCapacity)
      : capacityGb;
    if (!effectiveCapacityGb || effectiveCapacityGb <= 0) {
      setError('数据分区容量请输入大于 0 的数值（GB）');
      return;
    }
    if (diskFree?.free_bytes != null && effectiveCapacityGb * 1e9 > diskFree.free_bytes) {
      setError(`数据分区容量 ${effectiveCapacityGb}GB 超过目标磁盘剩余空间 ${(diskFree.free_bytes / 1e9).toFixed(1)}GB（${diskFree.path}），无法创建。请选更小的容量或清理磁盘。`);
      return;
    }
    setError('');
    setStatusMsg('');
    setDownloadLines([]);
    setDownloadPercent(null);

    const pkg = `system-images;android-${apiLevel};${tag};${abi}`;

    // Set up progress listener before starting install
    const unlisten = await listen<{ package: string; line: string }>('download-progress', (event) => {
      setDownloadLines((prev) => {
        const next = [...prev, event.payload.line];
        // Try to detect a percentage from the line
        const pctMatch = event.payload.line.match(/(\d+)%/);
        if (pctMatch) {
          setDownloadPercent(parseInt(pctMatch[1], 10));
        }
        return next;
      });
    });
    unlistenRef.current = unlisten;

    // Install system image
    setInstalling(true);
    setStatusMsg(`正在下载系统镜像：${pkg}…`);
    try {
      await invoke('install_system_image_cmd', { package: pkg });
      setStatusMsg('系统镜像已就绪。');
      setDownloadPercent(100);
    } catch (e: any) {
      setInstalling(false);
      // Clean up listener on error
      unlisten();
      unlistenRef.current = null;
      setError(`下载系统镜像失败：${e?.message ?? String(e)}`);
      return;
    }
    // Clean up listener after success
    unlisten();
    unlistenRef.current = null;
    setInstalling(false);

    // Create AVD with fingerprint profile (resolution/DPI set from profile)
    setCreating(true);
    setStatusMsg('正在创建手机…');
    try {
      await invoke('create_device', {
        name: name.trim(),
        apiLevel,
        abi,
        tag,
        fingerprintProfile: selectedProfile || null,
        hardwareKeyboard,
        dataPartitionGb: effectiveCapacityGb,
      });
      setName('');
      setSelectedProfile('');
      setStatusMsg('');
      onCreated();
      onClose();
    } catch (e: any) {
      setError(e?.message ?? String(e));
      setStatusMsg('');
    } finally {
      setCreating(false);
    }
  };

  const overlayClick = (e: React.MouseEvent) => {
    if ((e.target as HTMLElement).classList.contains('modal-overlay')) {
      onClose();
    }
  };

  const nextStep = () => setStep((s) => Math.min(s + 1, STEPS.length - 1));
  const prevStep = () => setStep((s) => Math.max(s - 1, 0));

  // ── Selected profile details for display ──
  const selectedProfileObj = profiles.find((p) => p.name === selectedProfile);

  if (!isOpen) return null;

  const busy = loading || creating || installing;

  return (
    <div className="modal-overlay" onClick={overlayClick}>
      <div className="modal" style={{ width: '520px' }}>
        <h2>新建手机</h2>

        {/* ── Step Indicators ── */}
        <div className="wizard-steps">
          {STEPS.map((label, i) => (
            <div
              key={label}
              className={`wizard-step ${i === step ? 'active' : ''} ${i < step ? 'done' : ''}`}
              onClick={() => { if (i < step) setStep(i); }}
            >
              <span className="wizard-step-num">{i < step ? '✓' : i + 1}</span>
              <span className="wizard-step-label">{label}</span>
            </div>
          ))}
        </div>

        {loading && (
          <p className="status-msg">
            <span className="status-spinner" /> 加载中…
          </p>
        )}

        {/* ═══════════════ STEP 0: Device Name + Fingerprint Profile ═══════════════ */}
        {step === 0 && (
          <div className="wizard-step-body">
            <label>手机名称</label>
            <input
              type="text"
              placeholder="我的手机"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoFocus
              disabled={busy}
            />

            <label>手机配置（决定分辨率与 DPI）</label>

            {/* Existing profiles list */}
            {profiles.length > 0 ? (
              <div className="profile-list">
                {profiles.map((p) => (
                  <div
                    key={p.name}
                    className={`profile-card ${selectedProfile === p.name ? 'profile-card-selected' : ''}`}
                    onClick={() => handleProfileSelect(p)}
                  >
                    <div className="profile-card-main">
                      <span className="profile-card-name">{p.name}</span>
                      <span className="profile-card-meta">
                        {p.brand} — {p.model} — {p.resolution_w}×{p.resolution_h} @ {p.dpi}dpi
                      </span>
                    </div>
                    <div className="profile-card-actions">
                      {selectedProfile === p.name && <span className="profile-check">✓</span>}
                      <button
                        className="btn-ghost profile-delete-btn"
                        onClick={(e) => { e.stopPropagation(); handleDeleteProfile(p.name); }}
                        title="删除配置"
                      >
                        ✕
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            ) : (
              <div className="image-desc">暂无手机配置，请在下方新建。</div>
            )}

            {/* Selected profile details */}
            {selectedProfileObj && (
              <div className="image-desc profile-details">
                <strong>{selectedProfileObj.name}</strong>
                <div className="profile-details-grid">
                  <span>品牌：{selectedProfileObj.brand}</span>
                  <span>型号：{selectedProfileObj.model}</span>
                  <span>厂商：{selectedProfileObj.manufacturer}</span>
                  <span>设备：{selectedProfileObj.device}</span>
                  <span>DPI：{selectedProfileObj.dpi}</span>
                  <span>分辨率：{selectedProfileObj.resolution_w}×{selectedProfileObj.resolution_h}</span>
                  {selectedProfileObj.api_level != null && (
                    <span>系统版本：API {selectedProfileObj.api_level}（创建将使用该 API 的镜像）</span>
                  )}
                </div>
                <div className="profile-fp">指纹：{selectedProfileObj.fingerprint}</div>
              </div>
            )}

            {/* Toggle New Profile Form */}
            {!showNewProfileForm ? (
              <button
                className="btn-secondary"
                style={{ marginTop: '8px', width: '100%' }}
                onClick={() => setShowNewProfileForm(true)}
                disabled={busy}
              >
                + 新建配置
              </button>
            ) : (
              <div className="new-profile-form">
                <h4 style={{ marginBottom: '12px', fontSize: '0.85rem', fontWeight: 600, color: 'var(--text-secondary)' }}>
                  新建手机配置
                </h4>
                <label>配置名称</label>
                <input
                  type="text"
                  placeholder="例如 Galaxy S24"
                  value={newProfile.name}
                  onChange={(e) => handleNewProfileChange('name', e.target.value)}
                />
                <div className="profile-form-row">
                  <div>
                    <label>品牌</label>
                    <input
                      type="text"
                      placeholder="samsung"
                      value={newProfile.brand}
                      onChange={(e) => handleNewProfileChange('brand', e.target.value)}
                    />
                  </div>
                  <div>
                    <label>型号</label>
                    <input
                      type="text"
                      placeholder="SM-S928B"
                      value={newProfile.model}
                      onChange={(e) => handleNewProfileChange('model', e.target.value)}
                    />
                  </div>
                </div>
                <div className="profile-form-row">
                  <div>
                    <label>厂商</label>
                    <input
                      type="text"
                      placeholder="samsung"
                      value={newProfile.manufacturer}
                      onChange={(e) => handleNewProfileChange('manufacturer', e.target.value)}
                    />
                  </div>
                  <div>
                    <label>设备代号</label>
                    <input
                      type="text"
                      placeholder="e3q"
                      value={newProfile.device}
                      onChange={(e) => handleNewProfileChange('device', e.target.value)}
                    />
                  </div>
                </div>
                <label>指纹</label>
                <input
                  type="text"
                  placeholder="samsung/e3qxxx/e3q:14/UP1A..."
                  value={newProfile.fingerprint}
                  onChange={(e) => handleNewProfileChange('fingerprint', e.target.value)}
                />
                <div className="profile-form-row">
                  <div>
                    <label>DPI</label>
                    <input
                      type="number"
                      value={newProfile.dpi}
                      onChange={(e) => handleNewProfileChange('dpi', parseInt(e.target.value) || 0)}
                    />
                  </div>
                  <div>
                    <label>分辨率（宽×高）</label>
                    <div style={{ display: 'flex', gap: '6px' }}>
                      <input
                        type="number"
                        placeholder="1080"
                        value={newProfile.resolution_w}
                        onChange={(e) => handleNewProfileChange('resolution_w', parseInt(e.target.value) || 0)}
                        style={{ flex: 1 }}
                      />
                      <span style={{ color: 'var(--text-muted)', alignSelf: 'center' }}>×</span>
                      <input
                        type="number"
                        placeholder="1920"
                        value={newProfile.resolution_h}
                        onChange={(e) => handleNewProfileChange('resolution_h', parseInt(e.target.value) || 0)}
                        style={{ flex: 1 }}
                      />
                    </div>
                  </div>
                </div>
                <div style={{ display: 'flex', gap: '8px', marginTop: '12px' }}>
                  <button className="btn-primary" onClick={handleSaveNewProfile} disabled={busy}>
                    保存配置
                  </button>
                  <button className="btn-secondary" onClick={() => setShowNewProfileForm(false)}>
                    Cancel
                  </button>
                </div>
              </div>
            )}
          </div>
        )}

        {/* ═══════════════ STEP 1: System Image ═══════════════ */}
        {step === 1 && (
          <div className="wizard-step-body">
            <label>API 级别</label>
            <select
              value={apiLevel ?? ''}
              onChange={(e) => handleApiChange(Number(e.target.value))}
              disabled={busy || apiLevels.length === 0}
            >
              {apiLevels.length === 0 && <option value="">-- 暂无可用 --</option>}
              {apiLevels.map((lvl) => (
                <option key={lvl} value={lvl}>API {lvl}</option>
              ))}
            </select>

            <label>ABI（架构）</label>
            <select
              value={abi}
              onChange={(e) => handleAbiChange(e.target.value)}
              disabled={busy || abis.length === 0}
            >
              {abis.length === 0 && <option value="">-- 请先选择 API --</option>}
              {abis.map((a) => (
                <option key={a} value={a}>{a}</option>
              ))}
            </select>

            <label>变体（Tag）</label>
            <select
              value={tag}
              onChange={(e) => setTag(e.target.value)}
              disabled={busy || tags.length === 0}
            >
              {tags.length === 0 && <option value="">-- 请先选择 ABI --</option>}
              {tags.map((t) => (
                <option key={t} value={t}>{t}</option>
              ))}
            </select>

            {currentDescription && (
              <div className="image-desc">{currentDescription}</div>
            )}

            <label>数据分区容量</label>
            <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap' }}>
              {[4, 6, 10, 16, 32].map((gb) => (
                <button
                  key={gb}
                  type="button"
                  className={!customCapacity && capacityGb === gb ? 'btn-primary' : 'btn-secondary'}
                  onClick={() => { setCapacityGb(gb); setCustomCapacity(''); }}
                  disabled={busy}
                >
                  {gb}GB
                </button>
              ))}
              <input
                type="number"
                min="1"
                step="0.5"
                placeholder="自定义 GB"
                value={customCapacity}
                onChange={(e) => setCustomCapacity(e.target.value)}
                disabled={busy}
                style={{ width: '110px' }}
              />
            </div>
            <div className="image-desc">
              {diskFree
                ? `目标磁盘剩余空间：${diskFree.free_bytes != null ? `${(diskFree.free_bytes / 1e9).toFixed(1)}GB` : '未知'}（${diskFree.path}）。容量超过剩余空间将无法创建。`
                : '目标磁盘剩余空间：读取中…'}
            </div>
          </div>
        )}

        {/* ── Messages ── */}
        {statusMsg && <p className="status-msg"><span className="status-spinner" /> {statusMsg}</p>}
        {error && <p className="error-msg">{error}</p>}

        {/* ── Download Progress Bar ── */}
        {installing && (
          <div className="download-progress">
            {downloadPercent !== null ? (
              <div className="progress-bar-container">
                <div className="progress-bar-fill" style={{ width: `${downloadPercent}%` }} />
                <span className="progress-bar-label">{downloadPercent}%</span>
              </div>
            ) : (
              <div className="progress-bar-container">
                <div className="progress-bar-indeterminate" />
                <span className="progress-bar-label">下载中…</span>
              </div>
            )}
            {downloadLines.length > 0 && (
              <div className="download-lines">
                {downloadLines.slice(-8).map((line, i) => (
                  <div key={i} className="download-line">{line}</div>
                ))}
              </div>
            )}
          </div>
        )}

        {/* ── Hardware Keyboard toggle ── */}
        {step === STEPS.length - 1 && (
          <label style={{ display: 'flex', alignItems: 'center', gap: '8px', marginTop: '12px', cursor: 'pointer' }}>
            <input
              type="checkbox"
              checked={hardwareKeyboard}
              onChange={(e) => setHardwareKeyboard(e.target.checked)}
            />
            <span>启用硬件键盘（在模拟器中使用电脑键盘）</span>
          </label>
        )}

        {/* ── Navigation Buttons ── */}
        <div className="modal-actions">
          <button className="btn-secondary" onClick={onClose} disabled={creating || installing}>
            取消
          </button>
          <div style={{ display: 'flex', gap: '8px', marginLeft: 'auto' }}>
            {step > 0 && (
              <button className="btn-secondary" onClick={prevStep} disabled={busy}>
                上一步
              </button>
            )}
            {step < STEPS.length - 1 ? (
              <button className="btn-primary" onClick={nextStep} disabled={busy}>
                下一步
              </button>
            ) : (
              <button
                className="btn-primary"
                onClick={handleCreate}
                disabled={busy || apiLevel === null}
              >
                {installing ? '下载中…' : creating ? '创建中…' : '创建手机'}
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
