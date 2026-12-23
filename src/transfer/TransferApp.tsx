import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  AlertCircle, ArrowDownToLine, ArrowUpFromLine, Check, CircleHelp, Copy, FolderOpen,
  Maximize2, Minus, Minimize2, Plus, QrCode, RotateCw, Smartphone, X,
} from 'lucide-react';
import { ThemedSelect, type SelectOption } from '../shared/ThemedSelect';
import type { AppSettings, ThemeMode } from '../shared/types';

type Adapter = { name: string; ip: string; kind: 'wifi' | 'ethernet' | 'other' };
type Pair = { id: string; code: string };
type Transfer = {
  id: string;
  name: string;
  size: number;
  done: number;
  direction: 'upload' | 'download';
  phase: 'preparing' | 'ready' | 'running' | 'complete' | 'failed' | 'cancelled';
  error?: string;
};
type Session = {
  adapterIp: string;
  url?: string;
  expiresIn: number;
  pairs: Pair[];
  connected?: string;
  transfers: Transfer[];
};
type Status = { session?: Session; receiveDir: string; notice?: string };

function formatAdapterLabel(adapter: Adapter): string {
  const type = { wifi: 'Wi-Fi', ethernet: '以太网', other: '' }[adapter.kind];
  const name = type && adapter.name !== type ? `${type} (${adapter.name})` : adapter.name;
  return `${name} · ${adapter.ip}`;
}

function getInitialThemeFromUrl(): ThemeMode {
  try {
    const t = new URLSearchParams(location.search).get('theme');
    if (t === 'light' || t === 'dark') {
      document.documentElement.setAttribute('data-theme', t);
      return t;
    }
  } catch {}
  return 'light';
}

function formatBytes(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 ** 2) return `${(bytes / 1024).toFixed(1)} KiB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 ** 2).toFixed(1)} MiB`;
  return `${(bytes / 1024 ** 3).toFixed(2)} GiB`;
}

function TransferTitleBar() {
  const [maximized, setMaximized] = useState(false);
  const lastDownRef = useRef<{ time: number; x: number; y: number }>({ time: 0, x: 0, y: 0 });

  useEffect(() => {
    const window = getCurrentWindow();
    let active = true;
    const syncMaximized = async () => {
      try {
        const value = await window.isMaximized();
        if (active) setMaximized(value);
      } catch {
        // 窗口关闭时查询可能已失效。
      }
    };
    void syncMaximized();
    const listener = window.onResized(syncMaximized);
    return () => {
      active = false;
      void listener.then((unlisten) => unlisten()).catch(() => {});
    };
  }, []);

  const handleToggleMaximize = async () => {
    try {
      const win = getCurrentWindow();
      const wasMaximized = await win.isMaximized();
      if (wasMaximized) {
        await win.unmaximize();
      } else {
        await win.maximize();
      }
      setMaximized(await win.isMaximized());
      window.requestAnimationFrame(() => {
        window.dispatchEvent(new Event('resize'));
      });
    } catch {}
  };

  const handleTitlebarMouseDown = (e: React.MouseEvent) => {
    if ((e.target as HTMLElement).closest('button')) return;
    if (e.button !== 0) return;
    const now = Date.now();
    const prev = lastDownRef.current;
    const dist = Math.hypot(e.screenX - prev.x, e.screenY - prev.y);
    if (e.detail === 2 || (now - prev.time < 320 && dist <= 6)) {
      lastDownRef.current = { time: 0, x: 0, y: 0 };
      e.preventDefault();
      void handleToggleMaximize();
      return;
    }
    lastDownRef.current = { time: now, x: e.screenX, y: e.screenY };
    void getCurrentWindow().startDragging().catch(() => {});
  };

  const controls = 'transfer-window-control';
  const sizeAction = maximized ? '窗口化还原' : '最大化';
  return (
    <header className="transfer-titlebar" onMouseDown={handleTitlebarMouseDown}>
      <div className="transfer-heading">
        <span className="transfer-symbol"><QrCode size={16} aria-hidden="true" /></span>
        <h1>文件互传</h1>
      </div>
      <div className="transfer-window-controls">
        <button type="button" className={controls} title="最小化" aria-label="最小化"
          onClick={() => void getCurrentWindow().minimize().catch(() => {})}><Minus size={14} /></button>
        <button type="button" className={controls} title={sizeAction} aria-label={sizeAction}
          onClick={() => void handleToggleMaximize()}>
          {maximized ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
        </button>
        <button type="button" className={`${controls} transfer-window-close`} title="关闭文件互传" aria-label="关闭文件互传"
          onClick={() => void getCurrentWindow().close().catch(() => {})}><X size={14} /></button>
      </div>
    </header>
  );
}

function TransferRow({ file, onCancel }: { file: Transfer; onCancel: (id: string) => void }) {
  const incoming = file.direction === 'upload';
  const Icon = incoming ? ArrowDownToLine : ArrowUpFromLine;
  const label = {
    preparing: '正在计算校验值',
    ready: '等待手机下载',
    running: incoming ? '正在接收' : '正在发送',
    complete: incoming ? '已保存 · 校验通过' : '已发送',
    failed: file.error || '传输失败',
    cancelled: '已取消',
  }[file.phase];

  return (
    <li className="transfer-row">
      <span className="transfer-symbol"><Icon aria-label={incoming ? '来自手机' : '发送到手机'} size={17} /></span>
      <div>
        <strong title={file.name}>{file.name}</strong>
        <span>{label} · {formatBytes(file.phase === 'running' ? file.done : file.size)}
          {file.phase === 'running' && ` / ${formatBytes(file.size)}`}
        </span>
        {file.phase === 'running' && <progress max={Math.max(1, file.size)} value={file.done} aria-label="传输进度" />}
      </div>
      {((!incoming && file.phase !== 'cancelled') || file.phase === 'running') && (
        <button className="transfer-icon" aria-label={incoming ? '取消接收' : '取消分享'} title={incoming ? '取消接收' : '取消分享'}
          onClick={() => onCancel(file.id)}><X size={17} /></button>
      )}
    </li>
  );
}

export function TransferApp() {
  const [theme, setTheme] = useState<ThemeMode>(getInitialThemeFromUrl);
  const [adapters, setAdapters] = useState<Adapter[]>([]);
  const [showAllAdapters, setShowAllAdapters] = useState(false);
  const [ip, setIp] = useState('');
  const [status, setStatus] = useState<Status>({ receiveDir: '' });
  const [qr, setQr] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [checking, setChecking] = useState(true);
  const [copied, setCopied] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [showDiagnostics, setShowDiagnostics] = useState(false);
  const isLight = theme === 'light';
  const session = status.session;
  const active = Boolean(session);
  const selected = adapters.find((adapter) => adapter.ip === ip);
  const commonAdapters = adapters.filter((adapter) => adapter.kind !== 'other');
  const otherAdapters = adapters.filter((adapter) => adapter.kind === 'other');
  const showOtherAdapters = showAllAdapters || !commonAdapters.length || selected?.kind === 'other';

  const adapterOptions = useMemo<Array<SelectOption<string>>>(() => {
    const list: Array<SelectOption<string>> = commonAdapters.map((adapter) => ({
      value: adapter.ip,
      label: formatAdapterLabel(adapter),
    }));
    if (showOtherAdapters && otherAdapters.length > 0) {
      list.push(
        ...otherAdapters.map((adapter) => ({
          value: adapter.ip,
          label: formatAdapterLabel(adapter),
          group: '其他网卡',
        })),
      );
    }
    return list;
  }, [commonAdapters, otherAdapters, showOtherAdapters]);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
    document.documentElement.style.backgroundColor = theme === 'light' ? '#fafaf9' : '#0a0a09';
  }, [theme]);

  const readStatus = useCallback(async () => {
    setStatus(await invoke<Status>('transfer_status'));
  }, []);

  const refreshAdapters = useCallback(async () => {
    setChecking(true);
    setError('');
    try {
      const current = await invoke<Adapter[]>('transfer_adapters');
      setAdapters(current);
      setIp((previous) => current.some((item) => item.ip === previous)
        ? previous
        : current.find((item) => item.kind !== 'other')?.ip ?? '');
    } catch (reason) {
      setError(String(reason));
    } finally {
      setChecking(false);
    }
  }, []);

  const run = useCallback(async (action: () => Promise<unknown>) => {
    setError('');
    setBusy(true);
    try {
      await action();
      await readStatus();
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }, [readStatus]);

  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const update = async () => {
      try {
        const next = await invoke<Status>('transfer_status');
        if (active) setStatus(next);
      } catch {
        if (active) setError('无法读取互传状态');
      } finally {
        if (active) timer = setTimeout(update, 800);
      }
    };
    void update();
    const themeListener = listen<AppSettings>('settings:updated', ({ payload }) => setTheme(payload.theme));
    return () => {
      active = false;
      clearTimeout(timer);
      void themeListener.then((unlisten) => unlisten()).catch(() => {});
    };
  }, []);

  useEffect(() => { void refreshAdapters(); }, [refreshAdapters]);

  useEffect(() => {
    let current = true;
    setQr('');
    setCopied(false);
    if (session?.url) {
      void invoke<string>('transfer_qr', { url: session.url }).then((image) => {
        if (current) setQr(image);
      }).catch((reason) => { if (current) setError(String(reason)); });
    }
    return () => { current = false; };
  }, [session?.url]);

  useEffect(() => {
    let current = true;
    const subscription = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (!current) return;
      setDragging(active && (payload.type === 'over' || payload.type === 'enter'));
      if (payload.type === 'drop' && payload.paths.length > 0) {
        if (active) void run(() => invoke('transfer_add_files', { paths: payload.paths }));
        else setError('开启互传后即可拖入文件');
      }
    });
    return () => {
      current = false;
      void subscription.then((unlisten) => unlisten()).catch(() => {});
    };
  }, [active, run]);

  function toggleOtherAdapters() {
    if (showOtherAdapters && selected?.kind === 'other') {
      setIp(commonAdapters[0]?.ip ?? '');
    }
    setShowAllAdapters(!showOtherAdapters);
  }

  async function copyAddress(url: string) {
    try {
      await navigator.clipboard.writeText(url);
      setCopied(true);
    } catch {
      setError('未能复制地址，可选中地址手动复制');
    }
  }

  async function chooseDirectory() {
    const path = await invoke<string | null>('pick_directory', { title: '选择文件接收目录' });
    if (path) await invoke('transfer_set_directory', { path });
  }

  return (
    <div className="transfer-shell app-canvas" data-theme={theme}>
      <TransferTitleBar />
      <main className="transfer-content">
        <div className="transfer-intro">
          <p>用相机扫码，即可在手机和电脑之间收发文件。</p>
          {active && <button className="transfer-button app-btn-subtle" disabled={busy}
            onClick={() => void run(() => invoke('transfer_stop'))}>结束互传</button>}
        </div>
        {(error || status.notice) && (
          <p className={`transfer-error${error ? ' is-error' : ''}`} role="alert">
            <AlertCircle size={15} className="shrink-0" aria-hidden="true" />
            <span>{error || status.notice}</span>
          </p>
        )}
        <div className="transfer-columns">
          <section className="transfer-panel app-card transfer-connection" aria-labelledby="transfer-connect-title">
            <div className="transfer-panel-title">
              <h2 id="transfer-connect-title">扫码连接</h2>
              <div className="transfer-actions">
                <button type="button" className="transfer-icon app-btn-subtle" title="连接帮助" aria-label="连接帮助"
                  aria-expanded={showDiagnostics} aria-controls="transfer-diagnostics"
                  onClick={() => setShowDiagnostics(!showDiagnostics)}><CircleHelp size={15} /></button>
                <button type="button" className="transfer-icon app-btn-subtle" title="刷新网卡" aria-label="刷新网卡"
                  onClick={() => void refreshAdapters()} disabled={checking}><RotateCw size={15} /></button>
              </div>
            </div>
            <div className="transfer-network">
              <div className="transfer-field-label">
                <label htmlFor="transfer-adapter">局域网网卡</label>
                {commonAdapters.length > 0 && otherAdapters.length > 0 && (
                  <button className="transfer-link" aria-expanded={showOtherAdapters} aria-controls="transfer-adapter"
                    onClick={toggleOtherAdapters}>{showOtherAdapters ? '只看常用网卡' : '显示全部网卡'}</button>
                )}
              </div>
              <ThemedSelect<string>
                id="transfer-adapter"
                value={ip}
                isLight={isLight}
                disabled={checking || !adapters.length}
                placeholder={checking ? '正在检测…' : adapters.length ? '请选择网卡' : '未检测到可用网卡'}
                ariaLabel="局域网网卡"
                className="w-full min-h-[32px]"
                options={adapterOptions}
                onChange={setIp}
              />
              {!checking && !adapters.length && (
                <p className="transfer-hint">连接 Wi-Fi 或网线后，刷新网卡列表。</p>
              )}
              {(!session || session.adapterIp !== ip) && (
                <button className="transfer-button transfer-primary" disabled={busy || checking || !ip}
                  onClick={() => void run(() => invoke('transfer_start', { ip }))}>
                  {session ? '切换网卡并重新出码' : '开启互传'}
                </button>
              )}
            </div>
            {session && !session.connected && !session.url && (
              <button className="transfer-button app-btn-subtle transfer-refresh" disabled={busy}
                onClick={() => void run(() => invoke('transfer_refresh_code'))}>刷新已过期的二维码</button>
            )}
            {session?.pairs.map((pair) => (
              <div className="transfer-pair" key={pair.id}>
                <div><span>核对手机上的配对码</span><strong>{pair.code}</strong></div>
                <div className="transfer-actions">
                  <button className="transfer-button transfer-primary" disabled={busy} onClick={() => void run(() => invoke('transfer_pair', { id: pair.id, accept: true }))}>允许</button>
                  <button className="transfer-button app-btn-subtle" disabled={busy} onClick={() => void run(() => invoke('transfer_pair', { id: pair.id, accept: false }))}>拒绝</button>
                </div>
              </div>
            ))}
            {session?.url && (
              <div className="transfer-qr">
                <div className="transfer-qr-image">
                  {qr ? <img src={qr} alt="iPhone 或 iPad 互传配对二维码" /> : <QrCode size={28} aria-label="正在生成二维码" />}
                </div>
                <div className="transfer-qr-guide">
                  <p>扫码后在电脑上确认配对。</p>
                  <span className="transfer-hint">二维码 {Math.floor(session.expiresIn / 60)}:{String(session.expiresIn % 60).padStart(2, '0')} 后过期</span>
                  <div className="transfer-address">
                    <input className="app-input" aria-label="互传地址" title={session.url} readOnly value={session.url}
                      onFocus={(event) => event.target.select()} />
                    <button className="transfer-icon app-btn-subtle" title={copied ? '已复制' : '复制地址'} aria-label={copied ? '已复制' : '复制地址'}
                      onClick={() => void copyAddress(session.url!)}>{copied ? <Check size={17} /> : <Copy size={17} />}</button>
                  </div>
                </div>
              </div>
            )}
            {session?.connected && <p className="transfer-connected" role="status"><Smartphone size={17} /> 已连接 {session.connected}</p>}
            <aside id="transfer-diagnostics" className="transfer-help transfer-hint" hidden={!showDiagnostics}>
              <p>手机打不开页面时，确认两台设备在同一网络，并检查 Windows 防火墙是否允许 LiteKit。校园网隔离设备时，可试手机热点。</p>
              <p>文件通过本地 HTTP 传输，建议只在信任的网络上使用。</p>
            </aside>
          </section>
          <section className={`transfer-panel app-card transfer-files ${dragging ? 'is-dragging' : ''}`} aria-labelledby="transfer-files-title">
            <div className="transfer-panel-title">
              <h2 id="transfer-files-title">传输文件</h2>
              <button className="transfer-button app-btn-subtle" disabled={!active || busy} onClick={() => void run(() => invoke('transfer_choose_files'))}><Plus size={16} /> 添加文件</button>
            </div>
            <div className="transfer-directory">
              <div><span>接收目录</span><strong title={status.receiveDir}>{status.receiveDir || '正在读取…'}</strong></div>
              <div className="transfer-actions">
                {!active && <button className="transfer-button app-btn-subtle" disabled={busy} onClick={() => void run(chooseDirectory)}>更改</button>}
                <button className="transfer-icon app-btn-subtle" title="打开接收目录" aria-label="打开接收目录"
                  onClick={() => void run(() => invoke('transfer_open_directory'))}><FolderOpen size={18} /></button>
              </div>
            </div>
            {session?.transfers.length ? (
              <ul className="transfer-list">
                {session.transfers.map((file) => <TransferRow key={file.id} file={file}
                  onCancel={(id) => void run(() => invoke('transfer_cancel', { id }))} />)}
              </ul>
            ) : (
              <div className="transfer-empty">
                <span className="transfer-symbol"><ArrowUpFromLine size={17} aria-hidden="true" /></span>
                <div>
                  <p>{active ? '拖入文件发送给手机' : '开启互传后可添加文件'}</p>
                  {active && <span>收到的文件也会显示在这里。</span>}
                </div>
              </div>
            )}
          </section>
        </div>
      </main>
    </div>
  );
}
