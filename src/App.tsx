import { useState, useEffect, useCallback } from 'react';
import { invoke } from '@tauri-apps/api/core';
import DeviceCard, { Device, deviceLabel } from './components/DeviceCard';
import CreateWizard from './components/CreateWizard';
import QuickActions from './components/QuickActions';
import ProxyCard from './components/ProxyCard';
import PerfCard from './components/PerfCard';
import FileExplorer from './components/FileExplorer';
import SettingsPanel from './components/SettingsPanel';
import DeviceIdentityPanel from './components/DeviceIdentityPanel';
interface BatchResult {
  success: string[];
  failed: { id: string; error: string }[];
}

// Mirrors SettingsPanel's Config (src/components/SettingsPanel.tsx).
interface Config {
  sdk_path: string | null;
  devices_dir: string;
  api_server_port: number;
  default_headless: boolean;
  auto_start_api: boolean;
  default_api_level: number;
  default_abi: string;
  default_tag: string;
}

export default function App() {
  const [devices, setDevices] = useState<Device[]>([]);
  const [selectedDeviceId, setSelectedDeviceId] = useState<string | null>(null);
  const [wizardOpen, setWizardOpen] = useState(false);
  const [fileExplorerDeviceId, setFileExplorerDeviceId] = useState<string | null>(null);
  const [selectMode, setSelectMode] = useState(false);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [globalError, setGlobalError] = useState<string | null>(null);
  // Config (default_headless) drives whether Start opens a window.
  const [config, setConfig] = useState<Config | null>(null);
  const [restartingId, setRestartingId] = useState<string | null>(null);
  // beta.171 remark editing (display alias only).
  const [remarkEditId, setRemarkEditId] = useState<string | null>(null);
  const [remarkDraft, setRemarkDraft] = useState('');

  const loadDevices = useCallback(async () => {
    try {
      const list = await invoke<Device[]>('list_devices');
      setDevices(list);
    } catch (e) {
      console.error('Failed to list devices:', e);
    }
  }, []);

  const syncDevices = useCallback(async () => {
    try {
      const list = await invoke<Device[]>('sync_device_statuses');
      setDevices(list);
    } catch (e) {
      console.error('Failed to sync device status:', e);
    }
  }, []);

  useEffect(() => { loadDevices(); }, [loadDevices]);

  // Load config once so Start honours the "默认无界面启动手机" setting.
  useEffect(() => {
    invoke<Config>('get_config').then(setConfig).catch(console.error);
  }, []);

  // Poll every device so externally started emulators are discovered too.
  useEffect(() => {
    void syncDevices();
    const interval = setInterval(syncDevices, 5000);
    return () => clearInterval(interval);
  }, [syncDevices]);

  // Keep selection valid: auto-select first device when selection is empty or stale
  useEffect(() => {
    if (devices.length === 0) {
      setSelectedDeviceId(null);
      return;
    }
    const exists = devices.find(d => d.id === selectedDeviceId);
    if (!exists) {
      setSelectedDeviceId(devices[0].id);
    }
  }, [devices, selectedDeviceId]);

  const selectedDevice = devices.find(d => d.id === selectedDeviceId) ?? null;

  const showError = (msg: string) => {
    setGlobalError(msg);
    setTimeout(() => setGlobalError(null), 5000);
  };

  const handleStart = async (id: string) => {
    try {
      // Headless by default (new default_headless=true); fall back to
      // headless while config is still loading so no window ever flashes.
      await invoke('start_device', { id, headless: config?.default_headless ?? true });
    } catch (e: any) {
      showError(`启动手机失败：${e?.message ?? String(e)}`);
    }
    await loadDevices();
  };

  const handleStop = async (id: string) => {
    try {
      await invoke('stop_device', { id });
    } catch (e: any) {
      showError(`停止手机失败：${e?.message ?? String(e)}`);
    }
    await loadDevices();
  };

  const handleRestart = async (id: string) => {
    setRestartingId(id);
    try {
      await invoke('restart_device', { id, headless: config?.default_headless ?? true });
    } catch (e: any) {
      showError(`重启手机失败：${e?.message ?? String(e)}`);
    } finally {
      setRestartingId(null);
    }
    await loadDevices();
  };

  const handleDelete = async (id: string) => {
    try {
      await invoke('delete_device', { id });
      if (selectedDeviceId === id) setSelectedDeviceId(null);
    } catch (e: any) {
      showError(`删除手机失败：${e?.message ?? String(e)}`);
    }
    await loadDevices();
  };

  const openRemarkEditor = (id: string) => {
    const dev = devices.find(d => d.id === id);
    setRemarkDraft(dev?.remark ?? '');
    setRemarkEditId(id);
  };

  const saveRemark = async (clear: boolean) => {
    if (!remarkEditId) return;
    try {
      await invoke('set_device_remark', {
        id: remarkEditId,
        remark: clear ? null : remarkDraft,
      });
      setRemarkEditId(null);
    } catch (e: any) {
      showError(`保存备注失败：${e?.message ?? String(e)}`);
    }
    await loadDevices();
  };

  const handleClone = async (id: string) => {
    const dev = devices.find(d => d.id === id);
    const name = dev ? `${dev.display_name}（副本）` : `${id} 的副本`;
    try {
      await invoke('clone_device', { sourceId: id, targetName: name });
      await loadDevices();
    } catch (e: any) {
      showError(`克隆手机失败：${e?.message ?? String(e)}`);
    }
  };

  const handleRootToggle = async (id: string): Promise<boolean> => {
    let ok = false;
    try {
      await invoke<string>('toggle_root', { id });
      ok = true;
    } catch (e: any) {
      showError(`Root 切换失败：${e?.message ?? String(e)}`);
    }
    await loadDevices();
    return ok;
  };

  const handleWritableToggle = async (id: string): Promise<boolean> => {
    let ok = false;
    try {
      await invoke<string>('toggle_writable_system', { id });
      ok = true;
    } catch (e: any) {
      showError(`系统盘切换失败：${e?.message ?? String(e)}`);
    }
    await loadDevices();
    return ok;
  };

  const handleDropApk = async (id: string, apkPath: string) => {
    try {
      console.log(`Installing APK: ${apkPath} on device ${id}`);
      await invoke('install_apk', { id, apkPath });
      await loadDevices();
    } catch (e) {
      console.error('Failed to install APK:', e);
    }
  };

  const handleCreate = async () => {
    setWizardOpen(false);
    await loadDevices();
  };

  const toggleSelect = (id: string, checked: boolean) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (checked) next.add(id);
      else next.delete(id);
      return next;
    });
  };

  const toggleSelectMode = () => {
    setSelectMode((prev) => !prev);
    setSelectedIds(new Set());
  };

  const selectedList = [...selectedIds];

  const batch = async (cmd: string) => {
    if (selectedList.length === 0) return;
    try {
      const res = await invoke<BatchResult>(cmd, { ids: selectedList });
      console.log(`Batch ${cmd}:`, res);
    } catch (e) {
      console.error(`Batch ${cmd} failed:`, e);
    }
    setSelectedIds(new Set());
    setSelectMode(false);
    await loadDevices();
  };

  const batchInstallApk = async () => {
    try {
      const { open } = await import('@tauri-apps/plugin-dialog');
      const path = await open({
        filters: [{ name: 'APK', extensions: ['apk'] }],
        multiple: false,
      });
      if (path) {
        for (const id of selectedList) {
          try {
            await invoke('install_apk', { id, apkPath: path });
          } catch (e) {
            console.error(`Failed to install APK on ${id}:`, e);
          }
        }
      }
    } catch (e) {
      console.error('Batch install APK failed:', e);
    }
    setSelectedIds(new Set());
    setSelectMode(false);
    await loadDevices();
  };

  return (
    <div className="app">
      {/* ── Glass Header ── */}
      <header className="app-header">
        <div className="app-header-brand">
          <img src="/icon-32.png" alt="来娱虚拟手机" className="app-header-logo" />
          <h1>来娱虚拟手机</h1>
        </div>
        <div className="app-header-actions">
          <button className="btn-icon" onClick={() => setSettingsOpen(true)} title="设置">
            ⚙
          </button>
          <button
            className={selectMode ? 'btn-primary' : 'btn-ghost'}
            onClick={toggleSelectMode}
          >
            {selectMode ? '取消' : '选择'}
          </button>
          <button className="btn-primary" onClick={() => setWizardOpen(true)}>
            + 新建手机
          </button>
        </div>
      </header>

      {/* ── Global Error Toast ── */}
      {globalError && (
        <div className="global-error-toast" onClick={() => setGlobalError(null)}>
          ⚠ {globalError}
        </div>
      )}

      {/* ── Content: Sidebar + Panel ── */}
      <div className="app-content">
        {/* ── Left Sidebar ── */}
        <aside className="app-sidebar">
          <div className="sidebar-header">
            <h2>手机</h2>
            <span className="sidebar-count">{devices.length}</span>
          </div>

          <div className="sidebar-device-list">
            {devices.length === 0 ? (
              <div className="sidebar-empty">
                <div className="sidebar-empty-icon">📱</div>
                <p>还没有手机。<br />点击“+ 新建手机”创建一个。</p>
              </div>
            ) : (
              devices.map((d) => (
                <DeviceCard
                  key={d.id}
                  device={d}
                  onStart={handleStart}
                  onStop={handleStop}
                  onDelete={handleDelete}
                  onClone={handleClone}
                  onDropApk={handleDropApk}
                  selectMode={selectMode}
                  selected={selectedIds.has(d.id)}
                  isActive={d.id === selectedDeviceId}
                  onSelect={toggleSelect}
                  onEditRemark={openRemarkEditor}
                  onClick={() => { if (!selectMode) setSelectedDeviceId(d.id); }}
                />
              ))
            )}
          </div>

          {/* Batch toolbar */}
          {selectedList.length > 0 && (
            <div className="sidebar-batch-toolbar">
              <span className="batch-count-badge">已选 {selectedList.length} 台</span>
              <button className="btn-batch" onClick={() => batch('batch_start')}>启动</button>
              <button className="btn-batch" onClick={() => batch('batch_stop')}>停止</button>
              <button className="btn-batch" onClick={batchInstallApk}>安装 APK</button>
              <button className="btn-batch btn-batch-danger" onClick={() => batch('batch_delete')}>删除</button>
            </div>
          )}
        </aside>

        {/* ── Right Panel ── */}
        <main className="app-panel">
          {!selectedDevice ? (
            <div className="panel-empty animate-in">
              <div className="panel-empty-icon">📱</div>
              <h3>选择一台手机</h3>
              <p>从左侧选择一台手机，查看详情、管理快照、浏览文件并控制模拟器。</p>
            </div>
          ) : (
            <div className="panel-device animate-in" key={selectedDevice.id}>
              {/* Device Hero */}
              <div className="panel-device-hero">
                <div className="panel-device-icon">📱</div>
                <div className="panel-device-info">
                  <div className="panel-device-name">
                    <span className="panel-device-name-text" title={deviceLabel(selectedDevice)}>
                      {deviceLabel(selectedDevice)}
                    </span>
                    <button
                      className="btn-ghost remark-edit-btn"
                      onClick={() => openRemarkEditor(selectedDevice.id)}
                      title="编辑备注（显示名，不改手机数据）"
                    >
                      ✏️ 备注
                    </button>
                    <span className={`status-badge ${selectedDevice.status === 'running' ? 'running' : 'stopped'}`}>
                      <span className="status-badge-dot" />
                      {selectedDevice.status === 'running' ? '运行中' : '已停止'}
                    </span>
                  </div>
                  <div className="panel-device-meta">
                    {selectedDevice.remark?.trim() && (
                      <span title={selectedDevice.display_name}>原名：{selectedDevice.display_name}</span>
                    )}
                    <span>📱 {selectedDevice.fingerprint_profile || selectedDevice.profile || 'custom'}</span>
                    <span>🔧 Android {(() => {
                      const v: Record<number, string> = {35:'15',34:'14',33:'13',32:'12L',31:'12',30:'11',29:'10',28:'9'};
                      const ver = v[selectedDevice.api_level];
                      return ver ? `${ver} (API ${selectedDevice.api_level})` : `API ${selectedDevice.api_level}`;
                    })()}</span>
                    <span>🔌 端口 {selectedDevice.port || '-'}</span>
                    {selectedDevice.root_enabled && <span>🔓 已 Root</span>}
                    {selectedDevice.magisk_root_enabled && <span>🧲 Magisk Root 已验证（LaiyuPhone 启动时生效）</span>}
                    {selectedDevice.magisk_root_state === 'pending' && (
                      <span title={selectedDevice.magisk_pending_reason || ''}>⚠️ Magisk Root 待验证（点「继续验证 Magisk Root」）</span>
                    )}
                    {selectedDevice.writable_system && <span>💾 系统可写</span>}
                  </div>
                </div>
                <div className="panel-device-actions">
                  {selectedDevice.status === 'running' ? (
                    <button className="btn-secondary" onClick={() => handleStop(selectedDevice.id)}>停止</button>
                  ) : (
                    <button className="btn-primary" onClick={() => handleStart(selectedDevice.id)}>启动</button>
                  )}
                  <button
                    className="btn-secondary"
                    disabled={restartingId === selectedDevice.id}
                    onClick={() => handleRestart(selectedDevice.id)}
                  >
                    {restartingId === selectedDevice.id ? '重启中…' : '重启'}
                  </button>
                  <button className="btn-secondary" onClick={() => handleClone(selectedDevice.id)}>克隆</button>
                  <button className="btn-danger" onClick={() => handleDelete(selectedDevice.id)}>删除</button>
                </div>
              </div>

              {/* Quick Actions Section */}
              <div className="panel-section">
                <div className="panel-section-title">快捷操作</div>
                <QuickActions
                  device_id={selectedDevice.id}
                  device_port={selectedDevice.port || undefined}
                  onOpenFiles={() => setFileExplorerDeviceId(selectedDevice.id)}
                  rootEnabled={selectedDevice.root_enabled}
                  magiskState={selectedDevice.magisk_root_state}
                  writableSystem={selectedDevice.writable_system}
                  onRootToggle={() => handleRootToggle(selectedDevice.id)}
                  onWritableToggle={() => handleWritableToggle(selectedDevice.id)}
                />
              </div>

              {/* Device Identity Section */}
              <div className="panel-section">
                <div className="panel-section-title">设备身份</div>
                <DeviceIdentityPanel
                  device_id={selectedDevice.id}
                  device_status={selectedDevice.status}
                  current_profile={selectedDevice.fingerprint_profile ?? undefined}
                />
              </div>

              {/* Performance Section */}
              <div className="panel-section">
                <div className="panel-section-title">性能</div>
                <PerfCard
                  device_id={selectedDevice.id}
                  isRunning={selectedDevice.status === 'running'}
                />
              </div>

              {/* Proxy Section */}
              <div className="panel-section">
                <div className="panel-section-title">代理</div>
                <ProxyCard
                  device_id={selectedDevice.id}
                  rootEnabled={selectedDevice.root_enabled}
                  magiskRootEnabled={selectedDevice.magisk_root_enabled}
                  isRunning={selectedDevice.status === 'running'}
                />
              </div>
            </div>
          )}
        </main>
      </div>

      {/* ── Remark editor (beta.171) ── */}
      {remarkEditId && (
        <div className="remark-modal-backdrop" onClick={() => setRemarkEditId(null)}>
          <div className="remark-modal" onClick={(e) => e.stopPropagation()}>
            <h3>编辑备注</h3>
            <p className="remark-modal-hint">
              备注只改列表和标题的显示名，方便区分手机（如账号邮箱）；手机数据、内部名称都不变。清空备注恢复显示原名。
            </p>
            <input
              className="remark-input"
              value={remarkDraft}
              maxLength={100}
              autoFocus
              placeholder="例如：主号 / jdgsmf7@gmail.com"
              onChange={(e) => setRemarkDraft(e.target.value)}
              onKeyDown={(e) => { if (e.key === 'Enter') void saveRemark(false); }}
            />
            <div className="remark-modal-actions">
              <button className="btn-ghost" onClick={() => void saveRemark(true)}>清空备注</button>
              <button className="btn-ghost" onClick={() => setRemarkEditId(null)}>取消</button>
              <button className="btn-primary" onClick={() => void saveRemark(false)}>保存</button>
            </div>
          </div>
        </div>
      )}

      {/* ── Modals ── */}
      <CreateWizard
        isOpen={wizardOpen}
        onClose={() => setWizardOpen(false)}
        onCreated={handleCreate}
      />

      {fileExplorerDeviceId && (
        <FileExplorer
          device_id={fileExplorerDeviceId}
          onClose={() => setFileExplorerDeviceId(null)}
        />
      )}

      {settingsOpen && (
        <SettingsPanel onClose={() => setSettingsOpen(false)} />
      )}

    </div>
  );
}
