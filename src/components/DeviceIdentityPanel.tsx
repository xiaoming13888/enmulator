import { useState, useEffect, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';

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
  imei?: string;
  imei2?: string;
  meid?: string;
  phone_number?: string;
  sim_operator?: string;
  sim_operator_name?: string;
  sim_country?: string;
  sim_serial?: string;
}

interface Props {
  device_id: string;
  device_status: string;
  current_profile?: string;
}

function generateAndroidId(): string {
  return Array.from({ length: 16 }, () => Math.floor(Math.random() * 16).toString(16)).join('');
}

function generateMac(): string {
  // Locally administered, unicast MAC
  const bytes = Array.from({ length: 6 }, (_, i) => {
    const b = Math.floor(Math.random() * 256);
    if (i === 0) return (b & 0xfe) | 0x02; // locally administered, unicast
    return b;
  });
  return bytes.map(b => b.toString(16).padStart(2, '0')).join(':');
}

const TIMEZONES = [
  'UTC', 'Europe/Istanbul', 'Europe/Paris', 'Europe/London', 'Europe/Berlin',
  'America/New_York', 'America/Los_Angeles', 'America/Chicago',
  'Asia/Dubai', 'Asia/Tokyo', 'Asia/Shanghai', 'Asia/Singapore',
  'Australia/Sydney', 'Africa/Johannesburg',
];

const LOCALES = [
  'en-US', 'en-GB', 'tr-TR', 'fr-FR', 'de-DE', 'es-ES',
  'it-IT', 'pt-BR', 'ru-RU', 'ar-SA', 'zh-CN', 'zh-TW',
  'ja-JP', 'ko-KR', 'nl-NL', 'pl-PL', 'sv-SE',
];

// Luhn algorithm — generates a valid 15-digit IMEI
function generateIMEI(): string {
  const digits: number[] = [];
  for (let i = 0; i < 14; i++) {
    digits.push(Math.floor(Math.random() * 10));
  }
  // Luhn check digit
  let sum = 0;
  for (let i = 0; i < 14; i++) {
    let d = digits[i];
    if (i % 2 === 1) {
      d *= 2;
      if (d > 9) d -= 9;
    }
    sum += d;
  }
  const check = (10 - (sum % 10)) % 10;
  return [...digits, check].join('');
}

type ApplyState = 'idle' | 'loading' | 'done' | 'error';

interface ImeiModuleStatus {
  magisk: boolean;
  magisk_version: string | null;
  zygisk_enabled: boolean | null;
  module_installed: boolean;
  module_version_code: number | null;
  module_pending_reboot: boolean;
  module_disabled: boolean;
  module_state: string;
  disk_evidence: string | null;
  bundled_version_code: number;
  needs_update: boolean;
  prop_imei: string;
  telephony_imei: string | null;
  android_api: number | null;
  log_tail: string | null;
  denylist_status: string | null;
  logcat_tail: string | null;
  summary: string;
}

export default function DeviceIdentityPanel({ device_id, device_status, current_profile }: Props) {
  const [profiles, setProfiles] = useState<FingerprintProfile[]>([]);
  const [mode, setMode] = useState<'preset' | 'custom'>('preset');

  // Preset picker state
  const [selectedBrand, setSelectedBrand] = useState('');
  const [selectedProfileName, setSelectedProfileName] = useState('');

  // Editable identity fields
  const [imei, setImei] = useState('');
  const [imei2, setImei2] = useState('');
  const [phoneNumber, setPhoneNumber] = useState('');
  const [simOperator, setSimOperator] = useState('');
  const [simOperatorName, setSimOperatorName] = useState('');
  const [simCountry, setSimCountry] = useState('');
  const [simSerial, setSimSerial] = useState('');

  // Device extras
  const [androidId, setAndroidId] = useState('');
  const [wifiMac, setWifiMac] = useState('');
  const [timezone, setTimezone] = useState('');
  const [locale, setLocale] = useState('');

  const [applyState, setApplyState] = useState<ApplyState>('idle');
  const [applyMsg, setApplyMsg] = useState('');
  const [extrasState, setExtrasState] = useState<ApplyState>('idle');
  const [extrasMsg, setExtrasMsg] = useState('');

  // Custom IMEI Magisk/Zygisk module
  const [moduleStatus, setModuleStatus] = useState<ImeiModuleStatus | null>(null);
  const [moduleState, setModuleState] = useState<ApplyState>('idle');
  const [moduleMsg, setModuleMsg] = useState('');

  useEffect(() => {
    if (device_status === 'running') {
      invoke<ImeiModuleStatus>('imei_module_status', { id: device_id })
        .then(setModuleStatus)
        .catch(() => {});
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [device_id, device_status]);

  useEffect(() => {
    invoke<FingerprintProfile[]>('list_profiles').then(p => {
      setProfiles(p);
      // Auto-select the device's current profile if set
      if (current_profile) {
        const match = p.find(fp => fp.name === current_profile);
        if (match) {
          setSelectedBrand(match.brand);
          setSelectedProfileName(match.name);
        }
      }
    }).catch(() => {});
  }, [current_profile]);

  // Unique brands from profiles
  const brands = useMemo(() => {
    const set = new Set(profiles.map(p => p.brand));
    return [...set].sort();
  }, [profiles]);

  // Models for selected brand
  const brandProfiles = useMemo(
    () => profiles.filter(p => p.brand === selectedBrand),
    [profiles, selectedBrand]
  );

  // Auto-fill from selected profile
  const selectedProfile = useMemo(
    () => profiles.find(p => p.name === selectedProfileName),
    [profiles, selectedProfileName]
  );

  useEffect(() => {
    if (!selectedProfile) return;
    setImei(selectedProfile.imei ?? '');
    setImei2(selectedProfile.imei2 ?? '');
    setPhoneNumber(selectedProfile.phone_number ?? '');
    setSimOperator(selectedProfile.sim_operator ?? '');
    setSimOperatorName(selectedProfile.sim_operator_name ?? '');
    setSimCountry(selectedProfile.sim_country ?? '');
    setSimSerial(selectedProfile.sim_serial ?? '');
  }, [selectedProfile]);

  const handleBrandChange = (brand: string) => {
    setSelectedBrand(brand);
    setSelectedProfileName('');
  };

  const handleApply = async () => {
    if (device_status !== 'running') {
      setApplyMsg('请先启动手机再应用身份');
      setApplyState('error');
      setTimeout(() => setApplyState('idle'), 3000);
      return;
    }
    setApplyState('loading');
    setApplyMsg('');
    try {
      const result = await invoke<string>('set_device_identity', {
        deviceId: device_id,
        imei: imei || null,
        imei2: imei2 || null,
        meid: null,
        phoneNumber: phoneNumber || null,
        simOperator: simOperator || null,
        simOperatorName: simOperatorName || null,
        simCountry: simCountry || null,
        simSerial: simSerial || null,
        // beta.151: without the selected profile the backend had no
        // model to apply, so About phone kept sdk_gphone64_x86_64
        // even though IMEI/phone/SIM applied fine.
        profileName: selectedProfileName || null,
      });
      setApplyState('done');
      setApplyMsg(result || '身份已应用');
      setTimeout(() => setApplyState('idle'), 8000);
    } catch (e: any) {
      setApplyState('error');
      setApplyMsg(e?.message ?? String(e));
      setTimeout(() => setApplyState('idle'), 5000);
    }
  };

  const refreshModuleStatus = async () => {
    if (device_status !== 'running') {
      setModuleMsg('请先启动手机再查看 IMEI 模块状态');
      setModuleState('error');
      return;
    }
    setModuleState('loading');
    try {
      const st = await invoke<ImeiModuleStatus>('imei_module_status', { id: device_id });
      setModuleStatus(st);
      setModuleMsg('');
      setModuleState('idle');
    } catch (e: any) {
      setModuleMsg(e?.message ?? String(e));
      setModuleState('error');
    }
  };

  const handleInstallModule = async () => {
    if (device_status !== 'running') {
      setModuleMsg('请先启动手机再安装 IMEI 模块');
      setModuleState('error');
      return;
    }
    setModuleState('loading');
    setModuleMsg('');
    try {
      const result = await invoke<string>('install_imei_module', { id: device_id });
      setModuleMsg(result);
      setModuleState('done');
      const st = await invoke<ImeiModuleStatus>('imei_module_status', { id: device_id })
        .catch(() => null);
      if (st) setModuleStatus(st);
    } catch (e: any) {
      setModuleMsg(e?.message ?? String(e));
      setModuleState('error');
    }
  };

  const handleApplyExtras = async () => {
    if (device_status !== 'running') {
      setExtrasMsg('请先启动手机');
      setExtrasState('error');
      setTimeout(() => setExtrasState('idle'), 3000);
      return;
    }
    if (!androidId && !wifiMac && !timezone && !locale) {
      setExtrasMsg('请至少填写一项');
      setExtrasState('error');
      setTimeout(() => setExtrasState('idle'), 3000);
      return;
    }
    setExtrasState('loading');
    setExtrasMsg('');
    try {
      const result = await invoke<string>('set_device_extras', {
        id: device_id,
        androidId: androidId || null,
        wifiMac: wifiMac || null,
        timezone: timezone || null,
        locale: locale || null,
      });
      setExtrasState('done');
      setExtrasMsg(result);
      setTimeout(() => setExtrasState('idle'), 4000);
    } catch (e: any) {
      setExtrasState('error');
      setExtrasMsg(e?.message ?? String(e));
      setTimeout(() => setExtrasState('idle'), 5000);
    }
  };

  const isRunning = device_status === 'running';

  return (
    <div className="identity-panel">
      {/* Mode toggle */}
      <div className="identity-mode-row">
        <span className="identity-mode-label">手机型号：</span>
        <div className="identity-mode-toggle">
          <button
            className={`identity-mode-btn ${mode === 'preset' ? 'active' : ''}`}
            onClick={() => setMode('preset')}
          >
            预设
          </button>
          <button
            className={`identity-mode-btn ${mode === 'custom' ? 'active' : ''}`}
            onClick={() => setMode('custom')}
          >
            自定义
          </button>
        </div>
      </div>

      {/* Preset picker */}
      {mode === 'preset' && (
        <div className="identity-preset-box">
          <div className="identity-field-row">
            <label>品牌</label>
            <select
              value={selectedBrand}
              onChange={e => handleBrandChange(e.target.value)}
              className="identity-select"
            >
              <option value="">— 请选择品牌 —</option>
              {brands.map(b => (
                <option key={b} value={b}>{b}</option>
              ))}
            </select>
          </div>
          <div className="identity-field-row">
            <label>名称</label>
            <select
              value={selectedProfileName}
              onChange={e => setSelectedProfileName(e.target.value)}
              className="identity-select"
              disabled={!selectedBrand}
            >
              <option value="">— 请选择型号 —</option>
              {brandProfiles.map(p => (
                <option key={p.name} value={p.name}>{p.name}</option>
              ))}
            </select>
          </div>
          {selectedProfile && (
            <div className="identity-field-row">
              <label>型号</label>
              <span className="identity-model-code">{selectedProfile.model}</span>
            </div>
          )}
        </div>
      )}

      {/* Identity fields */}
      <div className="identity-fields">
        {/* IMEI */}
        <div className="identity-field-row">
          <label>IMEI</label>
          <div className="identity-input-with-btn">
            <input
              type="text"
              value={imei}
              onChange={e => setImei(e.target.value)}
              placeholder="15 位 IMEI"
              maxLength={15}
              className="identity-input"
            />
            <button
              className="identity-regen-btn"
              onClick={() => setImei(generateIMEI())}
              title="生成随机有效 IMEI"
            >
              ↻
            </button>
          </div>
        </div>

        {/* IMEI2 */}
        <div className="identity-field-row">
          <label>IMEI2</label>
          <div className="identity-input-with-btn">
            <input
              type="text"
              value={imei2}
              onChange={e => setImei2(e.target.value)}
              placeholder="15 位 IMEI（SIM2）"
              maxLength={15}
              className="identity-input"
            />
            <button
              className="identity-regen-btn"
              onClick={() => setImei2(generateIMEI())}
              title="生成随机有效 IMEI"
            >
              ↻
            </button>
          </div>
        </div>

        {/* Phone Number */}
        <div className="identity-field-row">
          <label>手机号</label>
          <input
            type="text"
            value={phoneNumber}
            onChange={e => setPhoneNumber(e.target.value)}
            placeholder="+1 555 000 0000"
            className="identity-input"
          />
        </div>

        {/* SIM Operator */}
        <div className="identity-field-row">
          <label>SIM 运营商</label>
          <div style={{ display: 'flex', gap: 6 }}>
            <input
              type="text"
              value={simOperator}
              onChange={e => setSimOperator(e.target.value)}
              placeholder="MCC+MNC（例如 28602）"
              className="identity-input"
              style={{ flex: 1 }}
            />
            <input
              type="text"
              value={simOperatorName}
              onChange={e => setSimOperatorName(e.target.value)}
              placeholder="名称（例如 Turkcell）"
              className="identity-input"
              style={{ flex: 1 }}
            />
          </div>
        </div>

        {/* SIM Country */}
        <div className="identity-field-row">
          <label>SIM 国家/地区</label>
          <input
            type="text"
            value={simCountry}
            onChange={e => setSimCountry(e.target.value)}
            placeholder="ISO 代码（例如 tr、us）"
            className="identity-input"
            style={{ maxWidth: 120 }}
          />
        </div>
      </div>

      {/* Apply button */}
      <div className="identity-actions">
        {!isRunning && (
          <span className="identity-hint">启动手机后可通过 ADB 应用身份</span>
        )}
        {applyMsg && (
          <span className={`identity-msg ${applyState === 'error' ? 'identity-msg-error' : 'identity-msg-ok'}`}>
            {applyMsg}
          </span>
        )}
        <button
          className="btn-primary"
          onClick={handleApply}
          disabled={!isRunning || applyState === 'loading'}
          style={{ marginLeft: 'auto' }}
        >
          {applyState === 'loading' ? '应用中…' : applyState === 'done' ? '✓ 已应用' : '应用身份'}
        </button>
      </div>

      {/* ── Custom IMEI module (Magisk/Zygisk) ── */}
      <div className="identity-extras-divider">自定义 IMEI 显示（Magisk 模块）</div>
      <div className="identity-fields">
        <div className="identity-field-row">
          <span className="identity-hint" style={{ whiteSpace: 'pre-line' }}>
            模拟器 modem 的 IMEI 是写死的，上面「应用身份」只能把自定义 IMEI 写进属性。
            安装 IMEI 模块（需 Magisk + Zygisk）并重启手机后，设置→关于手机才会显示每台手机自己的 IMEI；
            之后改 IMEI 只需重新「应用身份」，不用重装模块。没有 Magisk 时请先启动手机，
            在手机运行中点「Magisk Root」（内置 Magisk 30.6，自动冷启动并验证，不要先停机；
            Root 只对这台手机、且只在从 LaiyuPhone 启动时生效），完成后再装模块。
          </span>
        </div>
        {moduleStatus && (
          <div className="identity-field-row">
            <span className="identity-hint" style={{ whiteSpace: 'pre-line' }}>
              {moduleStatus.summary}
              {moduleStatus.log_tail ? `\n模块日志（尾部）：\n${moduleStatus.log_tail}` : ''}
              {moduleStatus.denylist_status ? `\ndenylist 状态：${moduleStatus.denylist_status}` : ''}
              {moduleStatus.logcat_tail ? `\nlogcat LaiyuImei（尾部）：\n${moduleStatus.logcat_tail}` : ''}
              {moduleStatus.disk_evidence ? `\n磁盘证据（${moduleStatus.module_state}）：\n${moduleStatus.disk_evidence}` : ''}
            </span>
          </div>
        )}
        {moduleMsg && (
          <div className="identity-field-row">
            <span
              className={`identity-msg ${moduleState === 'error' ? 'identity-msg-error' : 'identity-msg-ok'}`}
              style={{ whiteSpace: 'pre-line' }}
            >
              {moduleMsg}
            </span>
          </div>
        )}
      </div>
      <div className="identity-actions">
        <button
          className="btn-primary"
          onClick={refreshModuleStatus}
          disabled={!isRunning || moduleState === 'loading'}
        >
          {moduleState === 'loading' ? '处理中…' : '刷新状态'}
        </button>
        <button
          className="btn-primary"
          onClick={handleInstallModule}
          disabled={!isRunning || moduleState === 'loading'}
          style={{ marginLeft: 'auto' }}
        >
          {moduleStatus?.module_installed && !moduleStatus?.needs_update
            ? '重装 IMEI 模块'
            : '安装/更新 IMEI 模块'}
        </button>
      </div>

      {/* ── Device Extras ── */}
      <div className="identity-extras-divider">设备附加信息</div>

      <div className="identity-fields">
        {/* Android ID */}
        <div className="identity-field-row">
          <label>Android ID</label>
          <div className="identity-input-with-btn">
            <input
              type="text"
              value={androidId}
              onChange={e => setAndroidId(e.target.value)}
              placeholder="16 位十六进制"
              maxLength={16}
              className="identity-input"
              style={{ fontFamily: 'monospace' }}
            />
            <button className="identity-regen-btn" onClick={() => setAndroidId(generateAndroidId())} title="生成随机 Android ID">↻</button>
          </div>
        </div>

        {/* WiFi MAC */}
        <div className="identity-field-row">
          <label>WiFi MAC</label>
          <div className="identity-input-with-btn">
            <input
              type="text"
              value={wifiMac}
              onChange={e => setWifiMac(e.target.value)}
              placeholder="xx:xx:xx:xx:xx:xx"
              className="identity-input"
              style={{ fontFamily: 'monospace' }}
            />
            <button className="identity-regen-btn" onClick={() => setWifiMac(generateMac())} title="生成随机本地 MAC">↻</button>
          </div>
        </div>

        {/* Timezone */}
        <div className="identity-field-row">
          <label>时区</label>
          <select
            value={timezone}
            onChange={e => setTimezone(e.target.value)}
            className="identity-select"
          >
            <option value="">— 保持当前 —</option>
            {TIMEZONES.map(tz => <option key={tz} value={tz}>{tz}</option>)}
          </select>
        </div>

        {/* Locale */}
        <div className="identity-field-row">
          <label>语言区域</label>
          <select
            value={locale}
            onChange={e => setLocale(e.target.value)}
            className="identity-select"
          >
            <option value="">— 保持当前 —</option>
            {LOCALES.map(l => <option key={l} value={l}>{l}</option>)}
          </select>
        </div>
      </div>

      <div className="identity-actions">
        {extrasMsg && (
          <span className={`identity-msg ${extrasState === 'error' ? 'identity-msg-error' : 'identity-msg-ok'}`}
            style={{ whiteSpace: 'pre-line' }}>
            {extrasMsg}
          </span>
        )}
        <button
          className="btn-primary"
          onClick={handleApplyExtras}
          disabled={!isRunning || extrasState === 'loading'}
          style={{ marginLeft: 'auto' }}
        >
          {extrasState === 'loading' ? '应用中…' : extrasState === 'done' ? '✓ 已应用' : '应用附加信息'}
        </button>
      </div>
    </div>
  );
}
