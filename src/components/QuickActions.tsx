import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

interface Props {
  device_id: string;
  device_port?: number;
  onOpenFiles?: () => void;
  rootEnabled?: boolean;
  magiskState?: string;
  writableSystem?: boolean;
  onRootToggle?: () => Promise<boolean>;
  onWritableToggle?: () => Promise<boolean>;
}

type ActionState = 'idle' | 'loading' | 'done' | 'error';

export default function QuickActions({
  device_id,
  device_port,
  onOpenFiles,
  rootEnabled,
  magiskState,
  writableSystem,
  onRootToggle,
  onWritableToggle,
}: Props) {
  const [states, setStates] = useState<Record<string, ActionState>>({});
  const [stateMsg, setStateMsg] = useState<Record<string, string>>({});
  const [gpsOpen, setGpsOpen] = useState(false);
  const [gpsLat, setGpsLat] = useState('41.0082');
  const [gpsLon, setGpsLon] = useState('28.9784');
  const [magiskResult, setMagiskResult] = useState<string | null>(null);
  const [playResult, setPlayResult] = useState<string | null>(null);

  // beta.167: result modals are always closable (Esc / overlay /
  // × / button), including while the operation is still running
  // or after a failure. Closing never cancels the operation;
  // the result modal reopens when it finishes.
  useEffect(() => {
    if (!magiskResult && !playResult) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setMagiskResult(null);
        setPlayResult(null);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [magiskResult, playResult]);

  const mark = (key: string, s: ActionState, msg = '') => {
    setStates((prev) => ({ ...prev, [key]: s }));
    setStateMsg((prev) => ({ ...prev, [key]: msg }));
    if (s === 'done') setTimeout(() => mark(key, 'idle'), 2000);
    if (s === 'error') setTimeout(() => mark(key, 'idle'), 4000);
  };

  const act = async (key: string, cmd: string, args?: Record<string, unknown>) => {
    mark(key, 'loading');
    try {
      const result = await invoke<string>(cmd, { id: device_id, ...args });
      mark(key, 'done', typeof result === 'string' ? result : '');
    } catch (e: any) {
      mark(key, 'error', e?.message ?? String(e));
    }
  };

  const handleGps = async () => {
    const lat = parseFloat(gpsLat);
    const lon = parseFloat(gpsLon);
    if (isNaN(lat) || isNaN(lon)) return;
    mark('gps', 'loading');
    try {
      await invoke('gps_set', { id: device_id, lat, lon });
      mark('gps', 'done');
      setGpsOpen(false);
    } catch {
      mark('gps', 'error');
    }
  };

  const handleResumeMagisk = async () => {
    mark('magisk_resume', 'loading');
    setMagiskResult('正在继续验证 Magisk Root：冷启动（带补丁 ramdisk）→ 四探针验证 → 开启 Zygisk，不重新打补丁，可能需要几分钟。此窗口可以关闭，不会中断操作，完成后会再次弹出结果。');
    try {
      const result = await invoke<string>('resume_magisk_verification', { id: device_id });
      setMagiskResult(result);
      mark('magisk_resume', 'done');
    } catch (e: any) {
      setMagiskResult(`Error: ${e?.message ?? String(e)}`);
      mark('magisk_resume', 'error');
    }
  };

  const handleMagiskRoot = async () => {
    mark('magisk', 'loading');
    setMagiskResult('正在执行 Magisk Root：手机运行中打补丁 → 自动冷启动 → 验证 Magisk/Zygisk，可能需要几分钟，请勿关闭 LaiyuPhone 或停止手机。此窗口可以关闭（Esc/✕/点空白处），不会中断操作，完成后会再次弹出结果。');
    try {
      const result = await invoke<string>('root_with_magisk', { id: device_id });
      setMagiskResult(result);
      mark('magisk', 'done');
    } catch (e: any) {
      setMagiskResult(`Error: ${e?.message ?? String(e)}`);
      mark('magisk', 'error');
    }
  };

  const handleInstallPlayStore = async () => {
    mark('play_store', 'loading');
    // Live stage progress from the backend (beta.150): each stage
    // （检查/下载/校验/解压/推送/写入） is shown as it runs, and a
    // failure names its stage with the raw error instead of a
    // blank message.
    const stages: string[] = ['正在安装 Play 商店，手机可能会自动重启一到两次，请勿关闭 LaiyuPhone 或停止手机…'];
    setPlayResult(stages.join('\n'));
    const unlisten = await listen<string>('play-store-progress', (event) => {
      stages.push(event.payload);
      setPlayResult(stages.join('\n'));
    }).catch(() => null);
    try {
      const result = await invoke<string>('install_play_store', { id: device_id });
      setPlayResult(result);
      mark('play_store', 'done');
    } catch (e: any) {
      setPlayResult(`安装失败：${e?.message ?? String(e)}`);
      mark('play_store', 'error');
    } finally {
      if (unlisten) unlisten();
    }
  };


  const handlePlaySignInDiagnostics = async () => {
    mark('play_diag', 'loading');
    setPlayResult('正在应用 Play 登录黑屏修复（WebView/渲染/锁屏确认/PIN）并抓取诊断…');
    try {
      const result = await invoke<string>('play_sign_in_diagnostics', { id: device_id });
      setPlayResult(result);
      mark('play_diag', 'done');
    } catch (e: any) {
      setPlayResult(`诊断失败：${e?.message ?? String(e)}`);
      mark('play_diag', 'error');
    }
  };

  // beta.170/171: Gmail flash-exit root cause is the debug-signed
  // system PrebuiltGmail rejected by GMS; repair overlays the
  // official-signed Gmail + Velvet (Google app) at the system paths
  // (Magisk, auto reboot, fallback user-app install for Gmail;
  // Velvet kept enabled only if verified opening, else re-disabled),
  // Play/GMS caches untouched.
  const handleGmailRepair = async () => {
    mark('gmail_repair', 'loading');
    const stages: string[] = ['正在修复 Gmail/Google 应用：用官方签名版同路径覆盖系统版 Gmail 与 Google 应用（Velvet），手机可能会自动重启一到两次，请勿关闭 LaiyuPhone 或停止手机…'];
    setPlayResult(stages.join('\n'));
    const unlisten = await listen<string>('play-store-progress', (event) => {
      stages.push(event.payload);
      setPlayResult(stages.join('\n'));
    }).catch(() => null);
    try {
      const result = await invoke<string>('gmail_repair_diagnostics', { id: device_id });
      setPlayResult(result);
      mark('gmail_repair', 'done');
    } catch (e: any) {
      setPlayResult(`Gmail/Google 应用修复失败：${e?.message ?? String(e)}`);
      mark('gmail_repair', 'error');
    } finally {
      if (unlisten) unlisten();
    }
  };

  // beta.165/166: Use password = Google Account password
  // (not lockscreen PIN) and that page renders black;
  // authenticate with the emulator fingerprint instead.
  // Enrollment is a FLAG_SECURE page (black in mirroring),
  // so beta.166 drives it automatically via uiautomator.
  const handleFingerprintAuth = async () => {
    mark('play_finger', 'loading');
    setPlayResult('指纹处理中：未录入会自动录入（录入页投屏黑屏是安全窗口规则，全程自动、约需半分钟，请勿关手机）；已录入会注入指纹触摸完成验证…');
    try {
      const result = await invoke<string>('play_fingerprint_auth', { id: device_id });
      setPlayResult(result);
      mark('play_finger', 'done');
    } catch (e: any) {
      setPlayResult(`指纹验证未成功：${e?.message ?? String(e)}`);
      mark('play_finger', 'error');
    }
  };

  // beta.166: 关闭锁屏PIN — clear lockscreen PIN 1234
  // (locksettings clear --old 1234, verified cleared) so
  // Play purchase verification may skip password/biometrics.
  const handleClearLockPin = async () => {
    mark('clear_pin', 'loading');
    setPlayResult('正在关闭锁屏 PIN（清除 PIN 1234 并校验）…');
    try {
      const result = await invoke<string>('play_clear_lock_credential', { id: device_id });
      setPlayResult(result);
      mark('clear_pin', 'done');
    } catch (e: any) {
      setPlayResult(`关闭锁屏PIN未成功：${e?.message ?? String(e)}`);
      mark('clear_pin', 'error');
    }
  };

  const handleWindowedRestart = async () => {
    mark('windowed', 'loading');
    setPlayResult('正在用模拟器窗口重启手机…开机后在模拟器自身窗口里打开 Play，在该窗口里输入谷歌账号密码（Use password 要的不是锁屏 PIN）。');
    try {
      await invoke('restart_device', { id: device_id, headless: false });
      setPlayResult('已用模拟器窗口重启。等手机开机后，在模拟器自身窗口里打开 Play → Verify your purchases → Use password，输入谷歌账号密码。完成后可停机再按平常方式启动回到投屏。');
      mark('windowed', 'done');
    } catch (e: any) {
      setPlayResult(`模拟器窗口重启失败：${e?.message ?? String(e)}`);
      mark('windowed', 'error');
    }
  };

  const btnClass = (key: string, activeClass = '') => {
    const s = states[key] || 'idle';
    return [
      'qa-btn',
      s === 'loading' ? 'loading' : '',
      s === 'done' ? 'done' : '',
      s === 'error' ? 'recording' : '',
      activeClass,
    ].filter(Boolean).join(' ');
  };

  const adbSerial = device_port ? `emulator-${device_port}` : null;

  return (
    <div>
      <div className="quick-actions">

        {/* GPS */}
        <button className={btnClass('gps')} onClick={() => setGpsOpen(true)} title="模拟 GPS 位置">
          <span className="qa-btn-icon">📍</span> GPS
        </button>

        {/* File Explorer */}
        <button className="qa-btn" onClick={onOpenFiles} title="文件管理器">
          <span className="qa-btn-icon">📁</span> 文件
        </button>

        {/* Root (adb root) */}
        {onRootToggle !== undefined && (
          <button
            className={btnClass('root', rootEnabled ? 'recording' : '')}
            onClick={async () => {
              mark('root', 'loading');
              const ok = onRootToggle ? await onRootToggle() : false;
              mark('root', ok ? 'done' : 'error');
            }}
            title={rootEnabled
              ? '取消 Root（adb unroot）— 从 ADB 守护进程移除 Root'
              : '通过 adb root 获取 Root — 需要 google_apis（非 Play 商店）镜像'}
          >
            <span className="qa-btn-icon">{rootEnabled ? '🔓' : '🔒'}</span>
            {rootEnabled ? '取消 Root' : 'ADB Root'}
          </button>
        )}

        {/* Writable System */}
        {onWritableToggle !== undefined && (
          <button
            className={btnClass('writable', writableSystem ? 'recording' : '')}
            onClick={async () => {
              mark('writable', 'loading');
              const ok = onWritableToggle ? await onWritableToggle() : false;
              mark('writable', ok ? 'done' : 'error');
            }}
            title={writableSystem
              ? '将系统盘切回只读'
              : '使 /system 可写（adb root + adb remount），仅本次运行有效，重启后恢复。'}
          >
            <span className="qa-btn-icon">{writableSystem ? '💾' : '🔐'}</span>
            {writableSystem ? '系统可写' : '系统只读'}
          </button>
        )}

        {/* Magisk Root */}
        <button
          className={btnClass('magisk')}
          onClick={handleMagiskRoot}
          title="用内置 Magisk 30.6 给这台手机 Root（Android 14 API 34 / Android 15 API 35 同路线）：请在手机运行中点击（不要先停机），会在运行中打补丁、自动冷启动并验证 su。Root 只对这台手机、且只在从 LaiyuPhone 启动时生效；外部启动（如 Android Studio）没有 Root。"
        >
          <span className="qa-btn-icon">🧲</span> Magisk Root
        </button>

        {/* Resume verification (additional setup done / pending) */}
        {magiskState === 'pending' && (
          <button
            className={btnClass('magisk_resume')}
            onClick={handleResumeMagisk}
            title="补丁已生成但尚未验证通过。若 Magisk App 提示「需要附加设置」，先打开 Magisk App 完成设置，再点这里继续验证（不重新打补丁）。"
          >
            <span className="qa-btn-icon">▶️</span> 继续验证 Magisk Root
          </button>
        )}

        {/* Remove Magisk Root (revoke: next launch boots stock) */}
        <button
          className={btnClass('magisk_remove')}
          onClick={async () => {
            mark('magisk_remove', 'loading');
            try {
              const result = await invoke<string>('remove_magisk_root', { id: device_id });
              setMagiskResult(result);
              mark('magisk_remove', 'done');
            } catch (e: any) {
              setMagiskResult(`Error: ${e?.message ?? String(e)}`);
              mark('magisk_remove', 'error');
            }
          }}
          title="移除这台手机的 Magisk Root：下次从 LaiyuPhone 启动使用原版 ramdisk（无 Root）。补丁文件保留不删，重新点 Magisk Root 即可恢复。"
        >
          <span className="qa-btn-icon">🧹</span> 移除 Magisk Root
        </button>

        {/* Install Magisk App */}
        <button
          className={btnClass('magisk_apk')}
          onClick={() => act('magisk_apk', 'install_magisk_apk')}
          title="在运行中的手机上补装 Magisk 应用 30.6（与 Root 核心同版本，一般 Magisk Root 时已自动安装）"
        >
          <span className="qa-btn-icon">📦</span> 安装 Magisk 应用
        </button>

        {/* Install / open Play Store (beta.147) */}
        <button
          className={btnClass('play_store')}
          onClick={handleInstallPlayStore}
          disabled={states['play_store'] === 'loading'}
          title="一键安装 Play 商店到这台运行中的手机（Android 14 API 34 / Android 15 API 35 x86_64 google_apis 镜像）：首次点击下载对应版本 Google 官方 Play 镜像约 1.5–1.7 GB 并校验哈希，装入 Magisk 模块并自动重启生效；已安装时点击直接打开。需要先完成 Magisk Root。手机未经 Play Protect 认证，登录可能需注册 GSF ID。"
        >
          <span className="qa-btn-icon">🛍️</span>
          {states['play_store'] === 'loading' ? '安装 Play 商店中…' : '安装 Play 商店'}
        </button>

        {/* Play sign-in black-screen fix + diagnostics (beta.159) */}
        <button
          className={btnClass('play_diag')}
          onClick={handlePlaySignInDiagnostics}
          disabled={states['play_diag'] === 'loading'}
          title="Play 登录走到 Verify your purchases 点 Use password 黑屏时点这里：启用并选定 WebView、渲染切 GL、启用锁屏确认、无锁屏密码时设 PIN 1234，并抓取焦点 Activity/WebView/日志诊断（显示在此并写入设备日志）。手机需运行中。"
        >
          <span className="qa-btn-icon">🩺</span>
          {states['play_diag'] === 'loading' ? '修复诊断中…' : 'Play 登录黑屏修复/诊断'}
        </button>

        {/* Gmail flash-exit repair (beta.168) */}
        <button
          className={btnClass('gmail_repair')}
          onClick={handleGmailRepair}
          disabled={states['gmail_repair'] === 'loading'}
          title="Gmail 闪退或 Google 应用一直崩溃（Google keeps stopping）时点这里：用 Google 官方签名版同路径覆盖系统版 Gmail 与 Google 应用（Velvet，需已 Root，自动重启一到两次），验证 Google 应用能打开才保持启用、失败自动恢复禁用不弹崩溃窗；不清 Play/GMS 缓存（不会重弹 Play 验证），诊断写入设备日志。手机需运行中。"
        >
          <span className="qa-btn-icon">✉️</span>
          {states['gmail_repair'] === 'loading' ? 'Gmail/Google 修复中…' : 'Gmail/Google 应用修复'}
        </button>

        {/* Fingerprint auth via emu finger touch (beta.165) */}
        <button
          className={btnClass('play_finger')}
          onClick={handleFingerprintAuth}
          disabled={states['play_finger'] === 'loading'}
          title="Play 验证走指纹：Use password 要的是谷歌账号密码（不是锁屏 PIN）且密码页黑屏。未录入指纹时点这里自动录入（录入页是安全窗口、投屏黑屏属正常，全程自动确认 PIN 1234 并注入触摸，无需看见页面）；已录入时在 Play 选 Use biometrics、出现指纹提示时点这里完成验证。"
        >
          <span className="qa-btn-icon">👆</span>
          {states['play_finger'] === 'loading' ? '指纹验证中…' : '指纹验证'}
        </button>

        {/* Clear lockscreen PIN (beta.166) */}
        <button
          className={btnClass('clear_pin')}
          onClick={handleClearLockPin}
          disabled={states['clear_pin'] === 'loading'}
          title="关闭这台手机的锁屏 PIN（执行 locksettings clear --old 1234 并校验已清除、关闭锁屏、清除 Play 缓存并重新打开 Play）。关闭后 Play 购买验证可能直接跳过密码/指纹；若仍弹验证，改走「指纹验证」。开机不会再自动设置 PIN。手机需运行中。"
        >
          <span className="qa-btn-icon">🔓</span>
          {states['clear_pin'] === 'loading' ? '关闭锁屏PIN中…' : '关闭锁屏PIN'}
        </button>

        {/* Restart with emulator window (beta.160) */}
        <button
          className={btnClass('windowed')}
          onClick={handleWindowedRestart}
          disabled={states['windowed'] === 'loading'}
          title="重启这台手机并打开模拟器自身窗口：Play 密码确认页等安全窗口在投屏里是黑的，在模拟器窗口里正常可见，可在那里输入你自己的锁屏密码/PIN。"
        >
          <span className="qa-btn-icon">🪟</span>
          {states['windowed'] === 'loading' ? '窗口重启中…' : '用模拟器窗口打开'}
        </button>

        {/* Hide Root (Magisk DenyList) */}
        <button
          className={btnClass('hide_root')}
          onClick={() => act('hide_root', 'hide_root', { packages: [] })}
          title="对 Google Play 服务、Play 商店和 GSF 隐藏 Magisk Root（Magisk DenyList）"
        >
          <span className="qa-btn-icon">🕶️</span> 隐藏 Root
        </button>

        {/* Screenshot */}
        <button
          className={btnClass('screenshot')}
          onClick={() => act('screenshot', 'take_screenshot')}
          title="截取运行中手机的屏幕截图（保存到临时目录）"
        >
          <span className="qa-btn-icon">📸</span> 截图
        </button>

        {/* Emulator Detection Bypass */}
        <button
          className={btnClass('bypass')}
          onClick={() => act('bypass', 'bypass_detection')}
          title="设置构建属性，使其看起来像量产设备"
        >
          <span className="qa-btn-icon">🛡️</span> 绕过检测
        </button>

      </div>

      {/* ADB Connection Info */}
      {adbSerial && (
        <div className="adb-info">
          <span className="adb-info-label">ADB 序列号</span>
          <code className="adb-info-serial">{adbSerial}</code>
          <span className="adb-info-hint">→ 配合使用 <code>adb -s {adbSerial} shell</code></span>
        </div>
      )}

      {/* Action feedback messages */}
      {Object.entries(stateMsg).map(([key, msg]) =>
        msg && states[key] !== 'idle' ? (
          <div key={key} className={`qa-msg ${states[key] === 'error' ? 'qa-msg-error' : 'qa-msg-ok'}`}>
            {msg}
          </div>
        ) : null
      )}

      {/* Magisk result modal */}
      {magiskResult && (
        <div className="modal-overlay" onClick={() => setMagiskResult(null)}>
          <div className="modal" onClick={e => e.stopPropagation()} style={{ maxWidth: 480, maxHeight: '85vh', overflowY: 'auto', position: 'relative' }}>
            <button aria-label="关闭" title="关闭（不会中断正在进行的操作，完成后会再次弹出结果）" onClick={() => setMagiskResult(null)} style={{ position: 'absolute', top: 12, right: 12, background: 'none', border: 'none', fontSize: '1.1rem', cursor: 'pointer', color: 'var(--text-secondary)' }}>✕</button>
            <h2>Magisk Root</h2>
            <pre style={{ whiteSpace: 'pre-wrap', fontSize: '0.78rem', color: 'var(--text-secondary)', marginBottom: 16 }}>
              {magiskResult}
            </pre>
            <div className="modal-actions" style={{ position: 'sticky', bottom: -32, background: 'var(--bg-card)', padding: '12px 0 4px' }}>
              <button className="btn-primary" onClick={() => setMagiskResult(null)}>关闭</button>
            </div>
          </div>
        </div>
      )}

      {/* Play Store result modal */}
      {playResult && (
        <div className="modal-overlay" onClick={() => setPlayResult(null)}>
          <div className="modal" onClick={e => e.stopPropagation()} style={{ maxWidth: 480, maxHeight: '85vh', overflowY: 'auto', position: 'relative' }}>
            <button aria-label="关闭" title="关闭（不会中断正在进行的操作，完成后会再次弹出结果）" onClick={() => setPlayResult(null)} style={{ position: 'absolute', top: 12, right: 12, background: 'none', border: 'none', fontSize: '1.1rem', cursor: 'pointer', color: 'var(--text-secondary)' }}>✕</button>
            <h2>Play 商店</h2>
            <pre style={{ whiteSpace: 'pre-wrap', fontSize: '0.78rem', color: 'var(--text-secondary)', marginBottom: 16 }}>
              {playResult}
            </pre>
            <div className="modal-actions" style={{ position: 'sticky', bottom: -32, background: 'var(--bg-card)', padding: '12px 0 4px' }}>
              <button className="btn-primary" onClick={() => setPlayResult(null)}>关闭</button>
            </div>
          </div>
        </div>
      )}

      {/* GPS Popup */}
      {gpsOpen && (
        <div className="modal-overlay" onClick={() => setGpsOpen(false)}>
          <div className="modal" onClick={e => e.stopPropagation()} style={{ minWidth: 320 }}>
            <h2>设置 GPS 位置</h2>
            <label>纬度</label>
            <input type="text" value={gpsLat} onChange={e => setGpsLat(e.target.value)} placeholder="41.0082" />
            <label>经度</label>
            <input type="text" value={gpsLon} onChange={e => setGpsLon(e.target.value)} placeholder="28.9784" />
            <div className="modal-actions" style={{ marginTop: 16 }}>
              <button className="btn-secondary" onClick={() => setGpsOpen(false)}>取消</button>
              <button className="btn-primary" onClick={handleGps} disabled={states['gps'] === 'loading'}>
                {states['gps'] === 'loading' ? '设置中…' : '设置位置'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
