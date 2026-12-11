import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  AudioLines,
  BookOpen,
  Camera,
  GripHorizontal,
  GripVertical,
  Loader2,
  Maximize2,
  Moon,
  Pipette,
  StickyNote,
  Sun,
  Video,
  X,
} from 'lucide-react';
import type {
  AppSettings,
  DockEdge,
  DockStateEvent,
  RecorderStatusEvent,
  SubtitleStatusEvent,
  ThemeMode,
} from '../shared/types';

function getInitialThemeFromUrl(): ThemeMode {
  try {
    const t = new URLSearchParams(window.location.search).get('theme');
    if (t === 'light' || t === 'dark') {
      document.documentElement.setAttribute('data-theme', t);
      return t;
    }
  } catch {}
  return 'light';
}

function surfaceRadiusForEdge(edge: DockEdge): string {
  switch (edge) {
    case 'top':
      return 'rounded-b-2xl rounded-t-none border-t-0';
    case 'bottom':
      return 'rounded-t-2xl rounded-b-none border-b-0';
    case 'left':
      return 'rounded-r-2xl rounded-l-none border-l-0';
    case 'right':
      return 'rounded-l-2xl rounded-r-none border-r-0';
    default:
      return 'rounded-full';
  }
}

export function DockApp() {
  const [initialTheme] = useState<ThemeMode>(getInitialThemeFromUrl);
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [dockState, setDockState] = useState<DockStateEvent>({
    edge: 'none',
    hidden: false,
  });
  const [subStatus, setSubStatus] = useState<SubtitleStatusEvent>({
    running: false,
    click_through: false,
    active_engine_label: '',
    error: null,
  });
  const [recStatus, setRecStatus] = useState<RecorderStatusEvent>({
    state: 'idle',
    format: 'mp4',
    elapsed_sec: 0,
    record_audio: false,
    file_path: null,
    error: null,
  });
  const [startingSub, setStartingSub] = useState(false);

  const theme: ThemeMode = settings?.theme ?? initialTheme;
  const isLight = theme === 'light';
  const isRecording = recStatus.state === 'recording' || recStatus.state === 'paused';
  const isVertical = dockState.edge === 'left' || dockState.edge === 'right';
  const isRetracted = dockState.edge !== 'none' && dockState.hidden;

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  useEffect(() => {
    invoke<AppSettings>('get_settings').then(setSettings).catch(() => {});
    invoke<SubtitleStatusEvent>('get_subtitle_status').then(setSubStatus).catch(() => {});
    invoke<RecorderStatusEvent>('get_recorder_status').then(setRecStatus).catch(() => {});
    invoke<DockStateEvent>('get_dock_state').then(setDockState).catch(() => {});

    const unlisteners: Array<() => void> = [];
    listen<AppSettings>('settings:updated', (e) => setSettings(e.payload)).then((fn) =>
      unlisteners.push(fn),
    );
    listen<SubtitleStatusEvent>('subtitle:status', (e) => {
      setSubStatus(e.payload);
      if (!e.payload.running) setStartingSub(false);
    }).then((fn) => unlisteners.push(fn));
    listen<RecorderStatusEvent>('recorder:status', (e) => setRecStatus(e.payload)).then((fn) =>
      unlisteners.push(fn),
    );
    listen<DockStateEvent>('dock:state', (e) => setDockState(e.payload)).then((fn) =>
      unlisteners.push(fn),
    );

    return () => {
      unlisteners.forEach((fn) => fn());
    };
  }, []);

  const onDragStart = (e: React.MouseEvent) => {
    if ((e.target as HTMLElement).closest('button')) return;
    if (e.button === 0) {
      getCurrentWindow().startDragging().catch(() => {});
    }
  };

  const handleToggleSubtitle = async () => {
    if (startingSub) return;
    setStartingSub(true);
    try {
      const next = await invoke<SubtitleStatusEvent>('toggle_subtitle');
      setSubStatus(next);
    } catch {}
    finally {
      setStartingSub(false);
    }
  };

  const handleToggleTheme = async () => {
    if (!settings) return;
    const next: AppSettings = {
      ...settings,
      theme: settings.theme === 'light' ? 'dark' : 'light',
    };
    setSettings(next);
    await invoke('save_settings', { newSettings: next }).catch(() => {});
  };

  const btnBase =
    'text-[var(--text-secondary)] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]';

  const iconBtnBase =
    'text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]';

  const toolBtnLayout = isVertical
    ? 'w-full px-1 py-1 rounded-xl text-[11px] leading-none font-medium flex flex-col items-center justify-center gap-0.5 whitespace-nowrap transition cursor-pointer'
    : 'px-1.5 py-1.5 rounded-full text-xs font-medium inline-flex items-center gap-1.5 whitespace-nowrap transition cursor-pointer';

  const edgeHandleWrapClass = (() => {
    switch (dockState.edge) {
      case 'top':
        return 'bottom-0 inset-x-0 h-[7px] flex items-center justify-center';
      case 'bottom':
        return 'top-0 inset-x-0 h-[7px] flex items-center justify-center';
      case 'left':
        return 'right-0 inset-y-0 w-[7px] flex items-center justify-center';
      case 'right':
        return 'left-0 inset-y-0 w-[7px] flex items-center justify-center';
      default:
        return 'hidden';
    }
  })();

  const edgeHandlePillClass = isVertical ? 'w-[5px] h-16 rounded-full' : 'h-[5px] w-20 rounded-full';

  return (
    <div data-theme={theme} className="relative w-full h-full bg-transparent overflow-hidden">
      {/* 缩进桌面边缘后露出的极简边沿触控条 */}
      {dockState.edge !== 'none' && (
        <div
          className={`pointer-events-none absolute z-20 transition-opacity duration-150 ${edgeHandleWrapClass} ${
            isRetracted ? 'opacity-100' : 'opacity-0'
          }`}
        >
          <div
            className={`${edgeHandlePillClass} border transition-colors ${
              isLight
                ? 'bg-[#141413]/55 border-white/70 shadow-sm'
                : 'bg-[#f2f2ef]/70 border-black/50 shadow-sm'
            }`}
          />
        </div>
      )}

      {/* 主悬浮工具栏本体：上下边横向 / 左右边纵向自适应排布 */}
      <div
        onMouseDown={onDragStart}
        className={`w-full h-full border cursor-grab active:cursor-grabbing transition-[opacity,background-color,border-color] duration-150 ${surfaceRadiusForEdge(
          dockState.edge,
        )} ${
          isVertical
            ? 'px-1.5 py-2.5 flex flex-col items-center justify-between gap-1'
            : 'px-2.5 flex flex-row items-center justify-between gap-1'
        } ${
          'bg-[var(--bg-elevated)] border-[var(--border-card)] text-[var(--text-primary)]'
        } ${isRetracted ? 'opacity-0 pointer-events-none' : 'opacity-100'}`}
      >
        {/* 拖拽把手 */}
        {isVertical ? (
          <GripHorizontal className="w-3.5 h-3.5 shrink-0 text-[var(--text-muted)]" />
        ) : (
          <GripVertical className="w-3.5 h-3.5 shrink-0 text-[var(--text-muted)]" />
        )}

        {/* 工具快捷入口 */}
        <div
          className={
            isVertical
              ? 'w-full flex flex-col items-center gap-1'
              : 'flex flex-row items-center gap-0.5'
          }
        >
          <button
            type="button"
            onClick={() =>
              invoke('start_screenshot', { hideSettings: false }).catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              )
            }
            title={`截图与识字 (${settings?.hotkeys.screenshot || 'Alt+1'})`}
            className={`${toolBtnLayout} ${btnBase}`}
          >
            <Camera className="w-3.5 h-3.5 shrink-0 text-[var(--text-primary)]" />
            <span>截图</span>
          </button>

          <button
            type="button"
            onClick={() =>
              invoke('note_create').catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              )
            }
            title={`桌面便签 (${settings?.hotkeys.note || 'Alt+2'})`}
            className={`${toolBtnLayout} ${btnBase}`}
          >
            <StickyNote className="w-3.5 h-3.5 shrink-0 text-[var(--text-primary)]" />
            <span>便签</span>
          </button>

          <button
            type="button"
            onClick={() =>
              invoke('open_dict_window_cmd', { initialQuery: null }).catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              )
            }
            title={`轻量词典 (${settings?.hotkeys.dictionary || 'Alt+3'})`}
            className={`${toolBtnLayout} ${btnBase}`}
          >
            <BookOpen className="w-3.5 h-3.5 shrink-0 text-[var(--text-primary)]" />
            <span>词典</span>
          </button>

          <button
            type="button"
            disabled={startingSub}
            onClick={handleToggleSubtitle}
            title={`实时字幕 (${settings?.hotkeys.toggle_subtitle || 'Alt+4'})`}
            className={`${toolBtnLayout} disabled:opacity-60 ${
              subStatus.running
                ? 'bg-[var(--ink)] text-[var(--ink-contrast)] hover:bg-[var(--ink)]'
                : btnBase
            }`}
          >
            {startingSub ? (
              <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin" />
            ) : (
              <AudioLines
                className={`w-3.5 h-3.5 shrink-0 ${
                  subStatus.running ? 'text-[var(--ink-contrast)]' : 'text-[var(--text-primary)]'
                }`}
              />
            )}
            <span>字幕</span>
          </button>

          <button
            type="button"
            onClick={() =>
              invoke('start_recorder_selector', { hideSettings: false }).catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              )
            }
            title={`轻量录屏 (${settings?.hotkeys.recorder || 'Alt+5'})`}
            className={`${toolBtnLayout} ${
              isRecording
                ? 'bg-[var(--ink)] text-[var(--ink-contrast)] hover:bg-[var(--ink)]'
                : btnBase
            }`}
          >
            <Video
              className={`w-3.5 h-3.5 shrink-0 ${
                isRecording
                  ? 'text-[var(--ink-contrast)] animate-pulse'
                  : 'text-[var(--text-primary)]'
              }`}
            />
            <span>{isRecording ? '停止' : '录屏'}</span>
          </button>

          <button
            type="button"
            onClick={() =>
              invoke('start_color_picker', { hideSettings: false }).catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              )
            }
            title={`屏幕取色器 (${settings?.hotkeys.color_picker || 'Alt+6'})`}
            className={`${toolBtnLayout} ${btnBase}`}
          >
            <Pipette className="w-3.5 h-3.5 shrink-0 text-[var(--text-primary)]" />
            <span>取色</span>
          </button>
        </div>

        {/* 分割线 */}
        <div
          className={`shrink-0 ${
            isVertical ? 'h-px w-6' : 'w-px h-4'
          } bg-[var(--border-hairline)]`}
        />

        {/* 窗口控制区 */}
        <div
          className={`flex items-center gap-0.5 shrink-0 ${
            isVertical ? 'flex-col' : 'flex-row'
          }`}
        >
          <button
            type="button"
            onClick={handleToggleTheme}
            className={`p-1.5 rounded-full transition cursor-pointer ${iconBtnBase}`}
            title={isLight ? '切换夜间模式' : '切换日间模式'}
          >
            {isLight ? <Moon className="w-3.5 h-3.5" /> : <Sun className="w-3.5 h-3.5" />}
          </button>

          <button
            type="button"
            onClick={() => invoke('open_main_from_dock').catch(() => {})}
            className={`p-1.5 rounded-full transition cursor-pointer ${iconBtnBase}`}
            title="展开完整主界面"
          >
            <Maximize2 className="w-3.5 h-3.5" />
          </button>

          <button
            type="button"
            onClick={() => invoke('close_dock_mode').catch(() => {})}
            className={`p-1.5 rounded-full transition cursor-pointer ${iconBtnBase}`}
            title="隐藏至系统托盘"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>
    </div>
  );
}
