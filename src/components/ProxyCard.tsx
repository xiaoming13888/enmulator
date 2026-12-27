import { useEffect, useState, type ClipboardEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { parseProxyPaste, type ParsedProxy } from '../utils/proxyParse';

interface Props {
  device_id: string;
  rootEnabled?: boolean;
  magiskRootEnabled?: boolean;
  isRunning?: boolean;
}

interface ProxyConfig {
  host: string;
  port: number;
  enabled: boolean;
  kind?: string;
  username?: string | null;
  // password is never sent back by the backend
}


interface DeviceProxyState {
  config: ProxyConfig | null;
  device_value_note?: string;
  forwarder_running?: boolean;
  forwarder_port?: number | null;
  forwarder_last_error?: string | null;
  forwarder_warning?: string | null;
  forwarder_success_count?: number;
  forwarder_last_target?: string | null;
  forwarder_attempted_count?: number;
  forwarder_failed_count?: number;
  forwarder_last_status?: string | null;
  dns_running?: boolean;
  dns_mode?: string | null;
  dns_query_count?: number;
  dns_success_count?: number;
  dns_failed_count?: number;
  dns_last_name?: string | null;
  dns_last_status?: string | null;
  dns_selftest_count?: number;
  dns_selftest_success_count?: number;
  dns_selftest_last_status?: string | null;
  dns_guest_state?: string | null;
  proxy_log_tail?: string[];
  proxy_log_path?: string;
  has_password: boolean;
  running: boolean;
  device_value: string | null;
}

type ActionState = 'idle' | 'loading' | 'done' | 'error';

export default function ProxyCard({ device_id, rootEnabled, magiskRootEnabled, isRunning }: Props) {
  const [proxyHost, setProxyHost] = useState('10.0.2.2');
  const [proxyPort, setProxyPort] = useState('8080');
  const [proxyEnabled, setProxyEnabled] = useState(false);
  const [proxyKind, setProxyKind] = useState('http');
  const [proxyUser, setProxyUser] = useState('');
  const [proxyPass, setProxyPass] = useState('');
  const [hasPassword, setHasPassword] = useState(false);
  const [showPass, setShowPass] = useState(false);
  const [deviceValue, setDeviceValue] = useState<string | null>(null);
  const [deviceValueNote, setDeviceValueNote] = useState('');
  const [forwarder, setForwarder] = useState<{ running: boolean; port: number | null; lastError: string | null; warning: string | null; logPath: string; successCount: number; lastTarget: string | null; attemptedCount: number; failedCount: number; lastStatus: string | null; logTail: string[]; dnsRunning: boolean; dnsMode: string | null; dnsQueryCount: number; dnsSuccessCount: number; dnsFailedCount: number; dnsLastName: string | null; dnsLastStatus: string | null; dnsSelftestCount: number; dnsSelftestSuccessCount: number; dnsSelftestLastStatus: string | null; dnsGuestState: string | null }>({
    running: false, port: null, lastError: null, warning: null, logPath: '', successCount: 0, lastTarget: null, attemptedCount: 0, failedCount: 0, lastStatus: null, logTail: [],
    dnsRunning: false, dnsMode: null, dnsQueryCount: 0, dnsSuccessCount: 0, dnsFailedCount: 0, dnsLastName: null, dnsLastStatus: null, dnsSelftestCount: 0, dnsSelftestSuccessCount: 0, dnsSelftestLastStatus: null, dnsGuestState: null,
  });
  const [msg, setMsg] = useState('');
  const [msgState, setMsgState] = useState<ActionState>('idle');
  const [states, setStates] = useState<Record<string, ActionState>>({});

  const applyStatus = (st: DeviceProxyState) => {
    setDeviceValue(st.device_value);
    setDeviceValueNote(st.device_value_note || '');
    setForwarder({
      running: Boolean(st.forwarder_running),
      port: st.forwarder_port ?? null,
      lastError: st.forwarder_last_error ?? null,
      warning: st.forwarder_warning ?? null,
      logPath: st.proxy_log_path || '',
      successCount: st.forwarder_success_count ?? 0,
      lastTarget: st.forwarder_last_target ?? null,
      attemptedCount: st.forwarder_attempted_count ?? 0,
      failedCount: st.forwarder_failed_count ?? 0,
      lastStatus: st.forwarder_last_status ?? null,
      logTail: st.proxy_log_tail ?? [],
      dnsRunning: Boolean(st.dns_running),
      dnsMode: st.dns_mode ?? null,
      dnsQueryCount: st.dns_query_count ?? 0,
      dnsSuccessCount: st.dns_success_count ?? 0,
      dnsFailedCount: st.dns_failed_count ?? 0,
      dnsLastName: st.dns_last_name ?? null,
      dnsLastStatus: st.dns_last_status ?? null,
      dnsSelftestCount: st.dns_selftest_count ?? 0,
      dnsSelftestSuccessCount: st.dns_selftest_success_count ?? 0,
      dnsSelftestLastStatus: st.dns_selftest_last_status ?? null,
      dnsGuestState: st.dns_guest_state ?? null,
    });
  };

  const mark = (key: string, s: ActionState) => {
    setStates((prev) => ({ ...prev, [key]: s }));
    if (s === 'done' || s === 'error') setTimeout(() => mark(key, 'idle'), 2500);
  };

  // beta.168: pasting a whole proxy string (host:port:user:pass,
  // user:pass@host:port, socks5://… etc.) into any proxy field
  // auto-fills protocol/host/port/username/password. A paste
  // that is not a recognisable proxy (lone password, plain host)
  // falls through to normal manual entry untouched.
  const applyParsedProxy = (parsed: ParsedProxy) => {
    if (parsed.kind) setProxyKind(parsed.kind);
    setProxyHost(parsed.host);
    setProxyPort(String(parsed.port));
    setProxyUser(parsed.username ?? '');
    setProxyPass(parsed.password ?? '');
    if (parsed.password) setHasPassword(false);
    setMsg('已自动识别代理格式并填入协议/主机/端口/用户名/密码，请核对后点「测试代理」或「启用」。');
    setMsgState('done');
  };
  const handleProxyPaste = (e: ClipboardEvent<HTMLInputElement>) => {
    if (proxyEnabled) return;
    const parsed = parseProxyPaste(e.clipboardData.getData('text'));
    if (parsed) {
      e.preventDefault();
      applyParsedProxy(parsed);
    }
  };
  // Whole string typed/autofilled into the host field is also
  // recognised when enabling/testing, not only on paste.
  const parseHostFieldIfNeeded = (): ParsedProxy | null => {
    const parsed = parseProxyPaste(proxyHost);
    if (parsed && (parsed.username !== undefined || parsed.kind !== undefined
        || String(parsed.port) !== proxyPort.trim() || parsed.host !== proxyHost.trim())) {
      applyParsedProxy(parsed);
      return parsed;
    }
    return null;
  };

  // Load the saved per-phone config + live read-back. (Previously the
  // card always showed defaults and swallowed backend errors, so a
  // stopped phone looked like the button was simply dead.)
  useEffect(() => {
    let cancelled = false;
    invoke<DeviceProxyState>('get_device_proxy', { id: device_id })
      .then((st) => {
        if (cancelled) return;
        if (st.config) {
          setProxyHost(st.config.host);
          setProxyPort(String(st.config.port));
          setProxyEnabled(st.config.enabled);
          setProxyKind(st.config.kind || 'http');
          setProxyUser(st.config.username || '');
        } else {
          setProxyEnabled(false);
        }
        setHasPassword(Boolean(st.has_password));
        setProxyPass('');
        applyStatus(st);
      })
      .catch(() => { /* keep defaults; toggle will surface errors */ });
    return () => { cancelled = true; };
  }, [device_id, isRunning]);

  useEffect(() => {
    if (!isRunning) return;
    const timer = setInterval(() => {
      invoke<DeviceProxyState>('get_device_proxy', { id: device_id })
        .then((st) => applyStatus(st))
        .catch(() => { /* keep last status */ });
    }, 5000);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [device_id, isRunning]);

  const handleProxyToggle = async () => {
    const key = 'proxy';
    const enabled = !proxyEnabled;
    const parsed = enabled ? null : parseHostFieldIfNeeded();
    const effHost = parsed ? parsed.host : proxyHost;
    const effKind = parsed?.kind ?? proxyKind;
    const effUser = parsed ? (parsed.username ?? '') : proxyUser;
    const effPass = parsed ? (parsed.password ?? '') : proxyPass;
    const portNum = parsed ? parsed.port : parseInt(proxyPort, 10);
    if (!effHost.trim() || isNaN(portNum) || portNum < 1 || portNum > 65535) {
      setMsg('请填写代理主机和端口（1–65535）。模拟器里访问电脑本机代理请填 10.0.2.2。');
      setMsgState('error');
      return;
    }
    mark(key, 'loading');
    setMsg('');
    try {
      const result = await invoke<string>('set_device_proxy', {
        id: device_id,
        host: effHost.trim(),
        port: portNum,
        enabled,
        kind: effKind,
        username: effUser.trim() || null,
        // Empty = keep the saved password (backend never echoes it).
        password: effPass || null,
      });
      if (effPass) setHasPassword(true);
      if (!effUser.trim()) setHasPassword(false);
      setProxyPass('');
      setProxyEnabled(enabled);
      setMsg(result);
      setMsgState('done');
      mark(key, 'done');
      const st = await invoke<DeviceProxyState>('get_device_proxy', { id: device_id }).catch(() => null);
      if (st) applyStatus(st);
    } catch (e: any) {
      setMsg(e?.message ?? String(e));
      setMsgState('error');
      mark(key, 'error');
    }
  };

  // Host-side upstream test: works before saving and while the
  // phone is stopped; shows classified Chinese result + exit IP.
  const handleTestProxy = async () => {
    const parsed = parseHostFieldIfNeeded();
    const effHost = parsed ? parsed.host : proxyHost;
    const effKind = parsed?.kind ?? proxyKind;
    const effUser = parsed ? (parsed.username ?? '') : proxyUser;
    const effPass = parsed ? (parsed.password ?? '') : proxyPass;
    const portNum = parsed ? parsed.port : parseInt(proxyPort, 10);
    if (!effHost.trim() || isNaN(portNum) || portNum < 1 || portNum > 65535) {
      setMsg('请先填写代理主机和端口（1–65535）再测试。');
      setMsgState('error');
      return;
    }
    mark('proxy_test', 'loading');
    setMsg('正在测试代理（从电脑直连上游验证握手/认证/出口 IP）…');
    setMsgState('idle');
    try {
      const result = await invoke<{ ok: boolean; summary: string }>('test_device_proxy', {
        id: device_id,
        host: effHost.trim(),
        port: portNum,
        kind: effKind,
        username: effUser.trim() || null,
        password: effPass || null,
      });
      setMsg(result.summary);
      setMsgState(result.ok ? 'done' : 'error');
      mark('proxy_test', result.ok ? 'done' : 'error');
    } catch (e: any) {
      setMsg(e?.message ?? String(e));
      setMsgState('error');
      mark('proxy_test', 'error');
    }
  };

  const handleInstallCert = async () => {
    const key = 'cert';
    try {
      const { open } = await import('@tauri-apps/plugin-dialog');
      const certPath = await open({
        title: '选择证书（.crt、.pem）',
        filters: [
          { name: '证书', extensions: ['crt', 'pem', 'cer', 'der'] },
        ],
        multiple: false,
      });
      if (!certPath) return;

      mark(key, 'loading');
      const result = await invoke<string>('install_cert', {
        id: device_id,
        certPath: certPath as string,
      });
      setMsg(result);
      setMsgState('done');
      mark(key, 'done');
    } catch (e: any) {
      setMsg(e?.message ?? String(e));
      setMsgState('error');
      mark(key, 'error');
    }
  };

  const stateClass = (key: string) => {
    const s = states[key] || 'idle';
    return `qa-btn${s === 'loading' ? ' loading' : ''}${s === 'done' ? ' done' : ''}${s === 'error' ? ' recording' : ''}`;
  };

  const hasRoot = Boolean(rootEnabled || magiskRootEnabled);
  const certDisabledReason = !isRunning
    ? '请先启动手机再安装证书'
    : !hasRoot
      ? '需要 Root：先在手机运行中点「Magisk Root」（或用 google_apis 镜像开 ADB Root）'
      : '';

  return (
    <div className="proxy-card">
      <div className="proxy-card-row">
        <input
          type="text"
          value={proxyHost}
          onChange={(e) => setProxyHost(e.target.value)}
          onPaste={handleProxyPaste}
          placeholder="host（本机代理填 10.0.2.2；也可直接粘贴整串代理自动识别）"
          disabled={proxyEnabled}
          className="proxy-input"
        />
        <span>:</span>
        <input
          type="number"
          value={proxyPort}
          onChange={(e) => setProxyPort(e.target.value)}
          onPaste={handleProxyPaste}
          placeholder="port"
          disabled={proxyEnabled}
          className="proxy-input"
        />
        <button
          className={`qa-btn${proxyEnabled ? ' recording' : ''}${states['proxy'] === 'loading' ? ' loading' : ''}${states['proxy'] === 'done' ? ' done' : ''}`}
          onClick={handleProxyToggle}
          disabled={states['proxy'] === 'loading'}
          title={proxyEnabled
            ? '关闭这台手机的代理'
            : isRunning
              ? '启用代理并立即应用到运行中的手机（回读确认）'
              : '保存代理配置，启动手机后自动应用'}
        >
          {proxyEnabled ? '关闭' : '启用'}
        </button>
        <button
          className={stateClass('proxy_test')}
          onClick={handleTestProxy}
          disabled={states['proxy_test'] === 'loading'}
          title="测试代理：已启用且转发器运行时经本地转发器模拟手机 CONNECT 自测；否则从电脑直连上游测试。显示出口 IP 或中文失败原因"
        >
          测试代理
        </button>
      </div>
      <div className="proxy-card-row">
        <select
          value={proxyKind}
          onChange={(e) => setProxyKind(e.target.value)}
          disabled={proxyEnabled}
          className="proxy-input"
          title="代理类型"
        >
          <option value="http">HTTP/HTTPS</option>
          <option value="socks5">SOCKS5</option>
        </select>
        <input
          type="text"
          value={proxyUser}
          onChange={(e) => setProxyUser(e.target.value)}
          onPaste={handleProxyPaste}
          placeholder="用户名（无认证可留空）"
          disabled={proxyEnabled}
          className="proxy-input"
          autoComplete="off"
        />
        <input
          type={showPass ? 'text' : 'password'}
          value={proxyPass}
          onChange={(e) => setProxyPass(e.target.value)}
          onPaste={handleProxyPaste}
          placeholder={hasPassword ? '密码已保存（留空不改）' : '密码'}
          disabled={proxyEnabled}
          className="proxy-input"
          autoComplete="new-password"
        />
        <button
          className="qa-btn"
          onClick={() => setShowPass(!showPass)}
          title={showPass ? '隐藏密码' : '显示密码'}
          type="button"
        >
          {showPass ? '隐藏' : '显示'}
        </button>
      </div>
      <div className="proxy-card-row">
        <span className="proxy-hint">
          所有代理（HTTP 带账号/无账号、SOCKS5）都经电脑本地转发器应用，手机内全局代理值为空是正常的；启动手机时 DNS 也经本地转发器走代理解析。运行中关闭→改配置→再启用连接立即热生效、关闭时 DNS 自动切直连；但运行中热启用时 DNS 路径需重启手机才切换（启动参数限制）。转发器意外停止会自动恢复。清空用户名会同时清除已保存密码。粘贴整串代理（host:port:用户名:密码、用户名:密码@host:port、socks5://…、http://… 等）到任意代理输入框会自动填入各字段。
        </span>
      </div>
      <div className="proxy-card-row">
        <span className="proxy-hint">
          {proxyEnabled
            ? isRunning
              ? `代理已启用${deviceValue ? `（手机当前：${deviceValue}）` : ''}${deviceValueNote ? `。${deviceValueNote}` : ''}`
              : '代理已保存，启动手机后自动应用（可先点「测试代理」确认上游可用）'
            : isRunning
              ? `代理未启用${deviceValue ? `（手机当前：${deviceValue}）` : ''}`
              : '手机未运行也可保存代理，启动后自动应用'}
        </span>
      </div>

      {proxyEnabled && (
        <div className="proxy-card-row">
          <span className="proxy-hint">
            {forwarder.running
              ? `本地转发器运行中（127.0.0.1:${forwarder.port ?? '-'}），手机连接 尝试 ${forwarder.attemptedCount} / 成功 ${forwarder.successCount} / 失败 ${forwarder.failedCount}${forwarder.lastStatus ? `，最近上游状态：${forwarder.lastStatus}` : ''}${forwarder.lastTarget ? `，最近目标 ${forwarder.lastTarget}` : ''}`
              : '本地转发器未运行（已尝试自动启动；请看下方日志最近记录）'}
            {forwarder.lastError ? `；最近错误：${forwarder.lastError}` : ''}
            {forwarder.warning ? `；⚠️ ${forwarder.warning}` : ''}
            {forwarder.logPath ? `；日志：${forwarder.logPath}` : ''}
          </span>
        </div>
      )}
      {(proxyEnabled || forwarder.dnsRunning) && (
        <div className="proxy-card-row">
          <span className="proxy-hint">
            {forwarder.dnsRunning
              ? `本地 DNS 转发运行中（0.0.0.0:53，手机经 10.0.2.2 访问，${forwarder.dnsMode || ''}解析），手机 DNS 查询 ${forwarder.dnsQueryCount} 次（成功 ${forwarder.dnsSuccessCount} / 失败 ${forwarder.dnsFailedCount}）${forwarder.dnsLastName ? `，最近查询 ${forwarder.dnsLastName}` : ''}${forwarder.dnsLastStatus ? `，最近状态：${forwarder.dnsLastStatus}` : ''}；转发器自测 ${forwarder.dnsSelftestCount} 次（成功 ${forwarder.dnsSelftestSuccessCount}${forwarder.dnsSelftestLastStatus ? `，最近：${forwarder.dnsSelftestLastStatus}` : ''}，自测不计入手机查询）${forwarder.dnsGuestState ? `；客机 DNS：${forwarder.dnsGuestState}` : '；客机 DNS 尚未应用（开机后自动应用）'}`
              : `本地 DNS 转发未运行${forwarder.dnsMode ? `（${forwarder.dnsMode}）` : ''}${forwarder.dnsLastStatus ? `：${forwarder.dnsLastStatus}` : '：手机 DNS 仍走电脑默认解析，如网页报 DNS 错误请重启手机'}`}
          </span>
        </div>
      )}
      {proxyEnabled && forwarder.logTail.length > 0 && (
        <div className="proxy-card-row">
          <pre className="proxy-hint" style={{ whiteSpace: 'pre-wrap', wordBreak: 'break-all', margin: 0 }}>
            {forwarder.logTail.join('\n')}
          </pre>
        </div>
      )}
      <div className="proxy-card-row">
        <button
          className={stateClass('cert')}
          onClick={handleInstallCert}
          title={certDisabledReason || '安装 CA 证书到系统证书目录（adb root 或 Magisk su）'}
          disabled={Boolean(certDisabledReason) || states['cert'] === 'loading'}
        >
          <span className="qa-btn-icon">📜</span> 安装证书
        </button>
        {certDisabledReason && (
          <span className="proxy-hint">{certDisabledReason}</span>
        )}
      </div>
      {msg && (
        <div className={`qa-msg ${msgState === 'error' ? 'qa-msg-error' : 'qa-msg-ok'}`}>
          {msg}
        </div>
      )}
    </div>
  );
}
