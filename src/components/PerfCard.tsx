import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';

interface PerfSettings {
  ram_mb: number;
  cpu_cores: number;
  gpu_mode: string;
}

interface PerfState {
  perf: PerfSettings;
  host_ram_mb: number;
  host_threads: number;
  accelerated: boolean;
  accel_output: string;
  accel_guidance: string;
  running: boolean;
  snapshot_note: string;
  disk_note: string;
}

// Per-phone performance settings (beta.132): GPU mode / RAM /
// cores were previously invisible and unchangeable (launch passed
// no -gpu/-memory/-cores at all). Changes apply at next start.
export default function PerfCard({ device_id, isRunning }: { device_id: string; isRunning?: boolean }) {
  const [state, setState] = useState<PerfState | null>(null);
  const [ramMb, setRamMb] = useState('4096');
  const [cores, setCores] = useState('4');
  const [gpuMode, setGpuMode] = useState('host');
  const [msg, setMsg] = useState('');
  const [msgError, setMsgError] = useState(false);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let cancelled = false;
    invoke<PerfState>('get_perf_state', { id: device_id })
      .then((st) => {
        if (cancelled) return;
        setState(st);
        setRamMb(String(st.perf.ram_mb));
        setCores(String(st.perf.cpu_cores));
        setGpuMode(st.perf.gpu_mode);
      })
      .catch((e: any) => {
        if (!cancelled) {
          setMsg(e?.message ?? String(e));
          setMsgError(true);
        }
      });
    return () => { cancelled = true; };
  }, [device_id, isRunning]);

  const handleSave = async () => {
    const ram = parseInt(ramMb, 10);
    const cpu = parseInt(cores, 10);
    if (isNaN(ram) || ram < 1024 || ram > 16384) {
      setMsg('内存请填 1024–16384 MB（推荐 4096）。');
      setMsgError(true);
      return;
    }
    if (isNaN(cpu) || cpu < 1 || cpu > 16) {
      setMsg('CPU 核数请填 1–16（推荐 4）。');
      setMsgError(true);
      return;
    }
    setSaving(true);
    setMsg('');
    try {
      const result = await invoke<string>('set_device_perf', {
        id: device_id,
        ramMb: ram,
        cpuCores: cpu,
        gpuMode,
      });
      setMsg(result);
      setMsgError(false);
    } catch (e: any) {
      setMsg(e?.message ?? String(e));
      setMsgError(true);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="proxy-card">
      {state && (
        <div className="proxy-card-row">
          <span className="proxy-hint">
            {state.accelerated ? '✅' : '⚠️'} {state.accel_guidance}
            {state.host_ram_mb > 0 && `（本机内存 ${Math.round(state.host_ram_mb / 1024)} GB，${state.host_threads} 线程）`}
          </span>
        </div>
      )}
      <div className="proxy-card-row">
        <label className="proxy-hint">内存 MB</label>
        <input
          type="number"
          value={ramMb}
          onChange={(e) => setRamMb(e.target.value)}
          className="proxy-input"
          min={1024}
          max={16384}
          step={512}
          title="分配给手机的内存（1024–16384 MB，推荐 4096）"
        />
        <label className="proxy-hint">CPU 核</label>
        <input
          type="number"
          value={cores}
          onChange={(e) => setCores(e.target.value)}
          className="proxy-input"
          min={1}
          max={16}
          title="分配给手机的 CPU 核数（1–16，推荐 4）"
        />
        <label className="proxy-hint">GPU</label>
        <select
          value={gpuMode}
          onChange={(e) => setGpuMode(e.target.value)}
          className="proxy-input"
          title="图形渲染方式"
        >
          <option value="host">主机加速（推荐）</option>
          <option value="auto">自动</option>
          <option value="software">软件渲染（慢，仅显卡驱动有问题时）</option>
        </select>
        <button className="qa-btn" onClick={handleSave} disabled={saving}>
          {saving ? '保存中…' : '保存性能设置'}
        </button>
      </div>
      <div className="proxy-card-row">
        <span className="proxy-hint">
          修改后需{isRunning ? '停止再启动' : '启动'}手机生效。启动时还会自动关闭手机动画以提升流畅度。
          {state ? ` ${state.snapshot_note} ${state.disk_note}` : ''}
        </span>
      </div>
      {msg && (
        <div className={`qa-msg ${msgError ? 'qa-msg-error' : 'qa-msg-ok'}`}>{msg}</div>
      )}
    </div>
  );
}
