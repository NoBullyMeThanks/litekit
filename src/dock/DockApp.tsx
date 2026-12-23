import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  ArrowLeftRight,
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
  const [previewEdge, setPreviewEdge] = useState<DockEdge>('none');
  const [surfaceAnim, setSurfaceAnim] = useState<
    'none' | 'enter' | 'exit' | 'morph-out' | 'morph-in' | 'snap'
  >('none');
  const [clickedBtn, setClickedBtn] = useState<string | null>(null);
  const surfaceAnimTimerRef = useRef<number | null>(null);
  const clickAnimTimerRef = useRef<number | null>(null);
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
    const playSurfaceAnim = (
      anim: 'none' | 'enter' | 'exit' | 'morph-out' | 'morph-in' | 'snap',
      clearAfterMs?: number,
    ) => {
      if (surfaceAnimTimerRef.current) window.clearTimeout(surfaceAnimTimerRef.current);
      setSurfaceAnim(anim);
      if (clearAfterMs) {
        surfaceAnimTimerRef.current = window.setTimeout(() => setSurfaceAnim('none'), clearAfterMs);
      }
    };

    listen<DockStateEvent>('dock:state', (e) => setDockState(e.payload)).then((fn) =>
      unlisteners.push(fn),
    );
    listen<DockEdge>('dock:preview', (e) => setPreviewEdge(e.payload)).then((fn) =>
      unlisteners.push(fn),
    );
    listen<string>('dock:appear', (e) => {
      if (e.payload === 'in') {
        playSurfaceAnim('enter', 220);
      } else if (e.payload === 'out') {
        playSurfaceAnim('exit', 180);
      }
    }).then((fn) => unlisteners.push(fn));
    listen<string>('dock:morph', (e) => {
      if (e.payload === 'out') {
        playSurfaceAnim('morph-out');
      } else if (e.payload === 'in') {
        playSurfaceAnim('morph-in', 210);
      } else if (e.payload === 'snap') {
        playSurfaceAnim('snap', 200);
      } else {
        playSurfaceAnim('none');
      }
    }).then((fn) => unlisteners.push(fn));

    return () => {
      unlisteners.forEach((fn) => fn());
    };
  }, []);

  useEffect(() => {
    return () => {
      if (surfaceAnimTimerRef.current) window.clearTimeout(surfaceAnimTimerRef.current);
      if (clickAnimTimerRef.current) window.clearTimeout(clickAnimTimerRef.current);
    };
  }, []);

  const triggerClickPop = (key: string) => {
    setClickedBtn(null);
    window.requestAnimationFrame(() => {
      setClickedBtn(key);
      if (clickAnimTimerRef.current) window.clearTimeout(clickAnimTimerRef.current);
      clickAnimTimerRef.current = window.setTimeout(() => setClickedBtn(null), 260);
    });
  };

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
    'text-[var(--text-primary)]/80 hover:bg-[var(--bg-subtle-hover)] hover:text-[var(--text-primary)]';

  const iconBtnBase =
    'text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle-hover)]';

  const btnMotion =
    'transition-colors duration-150 ease-[cubic-bezier(0.2,0,0,1)] active:scale-95 active:duration-75';

  const toolBtnLayout = `group w-7 h-7 rounded-full inline-flex items-center justify-center shrink-0 cursor-pointer ${btnMotion}`;
  const ctrlBtnLayout = `group w-7 h-7 rounded-full inline-flex items-center justify-center shrink-0 cursor-pointer ${btnMotion}`;
  const iconMotion =
    'shrink-0 transition-transform duration-150 ease-[cubic-bezier(0.2,0,0,1)] group-active:scale-95';

  const previewIndicatorClass = (() => {
    switch (previewEdge) {
      case 'top':
        return 'top-0.5 inset-x-0 h-[3px] flex items-center justify-center';
      case 'bottom':
        return 'bottom-0.5 inset-x-0 h-[3px] flex items-center justify-center';
      case 'left':
        return 'left-0.5 inset-y-0 w-[3px] flex items-center justify-center';
      case 'right':
        return 'right-0.5 inset-y-0 w-[3px] flex items-center justify-center';
      default:
        return 'hidden';
    }
  })();

  const previewBarSize =
    previewEdge === 'left' || previewEdge === 'right'
      ? isVertical
        ? 'w-[3px] h-20 rounded-full'
        : 'w-[3px] h-5 rounded-full'
      : isVertical
        ? 'h-[3px] w-5 rounded-full'
        : 'h-[3px] w-24 rounded-full';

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

  const surfaceAnimClass = (() => {
    switch (surfaceAnim) {
      case 'enter':
        return 'dock-enter';
      case 'exit':
        return 'dock-exit';
      case 'morph-out':
        return 'dock-morph-out';
      case 'morph-in':
        if (dockState.edge === 'left') return 'dock-morph-in-left';
        if (dockState.edge === 'right') return 'dock-morph-in-right';
        return 'dock-morph-in';
      case 'snap':
        return 'dock-snap-settle';
      default:
        return '';
    }
  })();

  return (
    <div data-theme={theme} className="relative w-full h-full bg-transparent overflow-hidden">
      {/* 缩进桌面边缘后露出的极简边沿触控条（日间/夜间模式统一使用深色主题配色） */}
      {dockState.edge !== 'none' && (
        <div
          className={`pointer-events-none absolute z-20 transition-opacity duration-150 ${edgeHandleWrapClass} ${
            isRetracted ? 'opacity-100' : 'opacity-0'
          }`}
        >
          <div
            className={`${edgeHandlePillClass} border bg-[#f2f2ef]/70 border-black/50 shadow-sm`}
          />
        </div>
      )}

      {/* 拖近可吸附屏幕边缘时的磁吸方向呼吸提示条（独立 GPU 合成层，零主线程重绘） */}
      {previewEdge !== 'none' && !isRetracted && (
        <div className={`pointer-events-none absolute z-30 ${previewIndicatorClass}`}>
          <div className={`${previewBarSize} bg-[var(--ink)] dock-edge-pulse`} />
        </div>
      )}

      {/* 极简纯图标悬浮工具栏：上下边横向 / 左右边纵向自适应排布 */}
      <div
        onMouseDown={onDragStart}
        className={`w-full h-full border cursor-grab active:cursor-grabbing will-change-[transform,opacity] transition-[opacity,background-color,border-color] duration-150 ${surfaceRadiusForEdge(
          dockState.edge,
        )} ${
          isVertical
            ? 'py-2 flex flex-col items-center justify-between'
            : 'px-2.5 flex flex-row items-center justify-between'
        } bg-[var(--bg-elevated)] text-[var(--text-primary)] ${
          previewEdge !== 'none' ? 'border-[var(--ink)]/55' : 'border-[var(--border-card)]'
        } ${surfaceAnimClass} ${isRetracted ? 'opacity-0 pointer-events-none' : 'opacity-100'}`}
      >
        {/* 拖拽把手 */}
        {isVertical ? (
          <GripHorizontal className="w-4 h-4 shrink-0 text-[var(--text-muted)]/75 transition-transform duration-200" />
        ) : (
          <GripVertical className="w-4 h-4 shrink-0 text-[var(--text-muted)]/75 transition-transform duration-200" />
        )}

        {/* 工具快捷入口（纯图标） */}
        <div
          className={
            isVertical
              ? 'flex flex-col items-center gap-0.5'
              : 'flex flex-row items-center gap-0.5'
          }
        >
          <button
            type="button"
            aria-label="截图与识字"
            onClick={() => {
              triggerClickPop('screenshot');
              invoke('start_screenshot', { hideSettings: false }).catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              );
            }}
            title={`截图与识字 (${settings?.hotkeys.screenshot || 'Alt+1'})`}
            className={`${toolBtnLayout} ${btnBase} ${
              clickedBtn === 'screenshot' ? 'dock-icon-pop' : ''
            }`}
          >
            <Camera className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
          </button>

          <button
            type="button"
            aria-label="桌面便签"
            onClick={() => {
              triggerClickPop('note');
              invoke('note_create').catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              );
            }}
            title={`桌面便签 (${settings?.hotkeys.note || 'Alt+2'})`}
            className={`${toolBtnLayout} ${btnBase} ${
              clickedBtn === 'note' ? 'dock-icon-pop' : ''
            }`}
          >
            <StickyNote className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
          </button>

          <button
            type="button"
            aria-label="轻量词典"
            onClick={() => {
              triggerClickPop('dict');
              invoke('open_dict_window_cmd', { initialQuery: null }).catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              );
            }}
            title={`轻量词典 (${settings?.hotkeys.dictionary || 'Alt+3'})`}
            className={`${toolBtnLayout} ${btnBase} ${
              clickedBtn === 'dict' ? 'dock-icon-pop' : ''
            }`}
          >
            <BookOpen className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
          </button>

          <button
            type="button"
            aria-label="实时字幕"
            disabled={startingSub}
            onClick={() => {
              triggerClickPop('subtitle');
              void handleToggleSubtitle();
            }}
            title={`实时字幕 (${settings?.hotkeys.toggle_subtitle || 'Alt+4'})`}
            className={`${toolBtnLayout} disabled:opacity-60 ${
              subStatus.running
                ? 'bg-[var(--ink)] text-[var(--ink-contrast)] hover:bg-[var(--ink)]'
                : btnBase
            } ${clickedBtn === 'subtitle' ? 'dock-icon-pop' : ''}`}
          >
            {startingSub ? (
              <Loader2 className="w-4 h-4 shrink-0 animate-spin" strokeWidth={1.85} />
            ) : (
              <AudioLines className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
            )}
          </button>

          <button
            type="button"
            aria-label={isRecording ? '停止录屏' : '轻量录屏'}
            onClick={() => {
              triggerClickPop('recorder');
              invoke('start_recorder_selector', { hideSettings: false }).catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              );
            }}
            title={
              isRecording
                ? '停止录屏'
                : `轻量录屏 (${settings?.hotkeys.recorder || 'Alt+5'})`
            }
            className={`${toolBtnLayout} ${
              isRecording
                ? 'bg-[var(--ink)] text-[var(--ink-contrast)] hover:bg-[var(--ink)]'
                : btnBase
            } ${clickedBtn === 'recorder' ? 'dock-icon-pop' : ''}`}
          >
            <Video
              className={`w-4 h-4 ${iconMotion} ${isRecording ? 'animate-pulse' : ''}`}
              strokeWidth={1.85}
            />
          </button>

          <button
            type="button"
            aria-label="屏幕取色器"
            onClick={() => {
              triggerClickPop('picker');
              invoke('start_color_picker', { hideSettings: false }).catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              );
            }}
            title={`屏幕取色器 (${settings?.hotkeys.color_picker || 'Alt+6'})`}
            className={`${toolBtnLayout} ${btnBase} ${
              clickedBtn === 'picker' ? 'dock-icon-pop' : ''
            }`}
          >
            <Pipette className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
          </button>

          <button
            type="button"
            aria-label="文件互传"
            onClick={() => {
              triggerClickPop('transfer');
              invoke('open_transfer_window').catch((err) =>
                invoke('show_toast', { kind: 'err', message: String(err) }).catch(() => {}),
              );
            }}
            title="文件互传（扫码收发原文件）"
            className={`${toolBtnLayout} ${btnBase} ${
              clickedBtn === 'transfer' ? 'dock-icon-pop' : ''
            }`}
          >
            <ArrowLeftRight className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
          </button>
        </div>

        {/* 分割线 */}
        <div
          className={`shrink-0 ${
            isVertical ? 'h-px w-5' : 'w-px h-4'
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
            aria-label={isLight ? '切换夜间模式' : '切换日间模式'}
            onClick={() => {
              triggerClickPop('theme');
              void handleToggleTheme();
            }}
            className={`${ctrlBtnLayout} ${iconBtnBase} ${
              clickedBtn === 'theme' ? 'dock-icon-pop' : ''
            }`}
            title={isLight ? '切换夜间模式' : '切换日间模式'}
          >
            {isLight ? (
              <Moon className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
            ) : (
              <Sun className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
            )}
          </button>

          <button
            type="button"
            aria-label="展开完整主界面"
            onClick={() => {
              triggerClickPop('expand');
              invoke('open_main_from_dock').catch(() => {});
            }}
            className={`${ctrlBtnLayout} ${iconBtnBase} ${
              clickedBtn === 'expand' ? 'dock-icon-pop' : ''
            }`}
            title="展开完整主界面"
          >
            <Maximize2 className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
          </button>

          <button
            type="button"
            aria-label="隐藏至系统托盘"
            onClick={() => {
              triggerClickPop('close');
              invoke('close_dock_mode').catch(() => {});
            }}
            className={`${ctrlBtnLayout} ${iconBtnBase} ${
              clickedBtn === 'close' ? 'dock-icon-pop' : ''
            }`}
            title="隐藏至系统托盘"
          >
            <X className={`w-4 h-4 ${iconMotion}`} strokeWidth={1.85} />
          </button>
        </div>
      </div>
    </div>
  );
}
