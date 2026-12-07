import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  Check,
  Copy,
  FolderOpen,
  GripVertical,
  Loader2,
  Pause,
  Play,
  Square,
  X,
} from 'lucide-react';
import type { AppSettings, RecorderStatusEvent, ThemeMode } from '../shared/types';

function formatTimer(sec: number): string {
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

export function RecorderBarApp() {
  const [status, setStatus] = useState<RecorderStatusEvent>({
    state: 'recording',
    format: 'mp4',
    elapsed_sec: 0,
    record_audio: true,
    file_path: null,
    error: null,
  });
  const [copied, setCopied] = useState(false);
  const [theme, setTheme] = useState<ThemeMode>('dark');

  const isLight = theme === 'light';

  useEffect(() => {
    invoke<AppSettings>('get_settings')
      .then((s) => setTheme(s.theme ?? 'dark'))
      .catch(() => {});

    invoke<RecorderStatusEvent>('get_recorder_status')
      .then((res) => {
        if (res && res.state !== 'idle') setStatus(res);
      })
      .catch(() => {});

    const unlistenRec = listen<RecorderStatusEvent>('recorder:status', (e) => {
      setStatus(e.payload);
    });
    const unlistenSettings = listen<AppSettings>('settings:updated', (e) => {
      setTheme(e.payload.theme ?? 'dark');
    });

    return () => {
      unlistenRec.then((fn) => fn());
      unlistenSettings.then((fn) => fn());
    };
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && (status.state === 'done' || status.state === 'error')) {
        invoke('close_recorder_bar').catch(() => {});
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [status.state]);

  const onDragStart = (e: React.MouseEvent) => {
    if ((e.target as HTMLElement).closest('button')) return;
    getCurrentWindow().startDragging().catch(() => {});
  };

  return (
    <div data-theme={theme} className="w-full h-full p-1">
      <div
        onMouseDown={onDragStart}
        className={`w-full h-full rounded-full border backdrop-blur-xl shadow-2xl px-3 flex items-center justify-between gap-2 cursor-grab active:cursor-grabbing transition-colors duration-200 ${
          isLight
            ? 'bg-white/95 border-slate-900/12 text-slate-900'
            : 'bg-[#101217]/94 border-white/14 text-zinc-100'
        }`}
      >
        {(status.state === 'recording' || status.state === 'paused') && (
          <>
            <div className="flex items-center gap-2 min-w-0">
              <GripVertical
                className={`w-3.5 h-3.5 shrink-0 ${isLight ? 'text-slate-400' : 'text-zinc-500'}`}
              />
              <span
                className={`w-2.5 h-2.5 rounded-full shrink-0 ${
                  status.state === 'paused'
                    ? 'bg-amber-400'
                    : 'bg-rose-500 animate-pulse shadow-[0_0_8px_rgba(244,63,94,0.8)]'
                }`}
              />
              <span
                className={`text-xs font-mono font-medium tabular-nums ${
                  isLight ? 'text-slate-900' : 'text-zinc-100'
                }`}
              >
                {formatTimer(status.elapsed_sec)}
              </span>
              <span
                className={`px-1.5 py-0.5 rounded text-[10px] font-mono uppercase ${
                  isLight ? 'bg-slate-900/[0.07] text-slate-600' : 'bg-white/[0.08] text-zinc-300'
                }`}
              >
                {status.format}
              </span>
            </div>

            <div className="flex items-center gap-1">
              <button
                onClick={() => invoke('toggle_recording_pause').catch(() => {})}
                className={`p-1.5 rounded-full cursor-pointer transition ${
                  isLight
                    ? 'text-slate-600 hover:bg-slate-900/[0.07]'
                    : 'text-zinc-300 hover:bg-white/10'
                }`}
                title={status.state === 'paused' ? '继续录制' : '暂停'}
              >
                {status.state === 'paused' ? (
                  <Play className="w-3.5 h-3.5 fill-current text-emerald-500" />
                ) : (
                  <Pause className="w-3.5 h-3.5" />
                )}
              </button>
              <button
                onClick={() => invoke('stop_screen_recording').catch(() => {})}
                className="px-2.5 py-1 rounded-full bg-rose-500 hover:bg-rose-400 text-white text-xs font-medium inline-flex items-center gap-1 cursor-pointer transition"
                title="停止并保存 (Alt+V)"
              >
                <Square className="w-3 h-3 fill-current" />
                停止
              </button>
            </div>
          </>
        )}

        {status.state === 'saving' && (
          <div
            className={`w-full flex items-center justify-center gap-2 text-xs ${
              isLight ? 'text-slate-600' : 'text-zinc-300'
            }`}
          >
            <Loader2 className="w-3.5 h-3.5 animate-spin text-cyan-500" />
            正在封装 {status.format.toUpperCase()}...
          </div>
        )}

        {status.state === 'done' && (
          <>
            <div className="flex items-center gap-1.5 min-w-0 text-xs text-emerald-500 font-medium">
              <Check className="w-3.5 h-3.5 shrink-0" />
              <span className="truncate">已保存</span>
            </div>
            <div className="flex items-center gap-1 shrink-0">
              {status.file_path && (
                <>
                  <button
                    onClick={() =>
                      invoke('open_recording_folder', { filePath: status.file_path }).catch(
                        () => {},
                      )
                    }
                    className={`px-2 py-1 rounded-full text-[11px] inline-flex items-center gap-1 cursor-pointer transition ${
                      isLight
                        ? 'bg-slate-900/[0.07] hover:bg-slate-900/[0.12] text-slate-700'
                        : 'bg-white/[0.08] hover:bg-white/[0.15] text-zinc-200'
                    }`}
                    title="在文件夹中定位"
                  >
                    <FolderOpen className="w-3 h-3 text-cyan-500" />
                    目录
                  </button>
                  <button
                    onClick={async () => {
                      if (!status.file_path) return;
                      await invoke('copy_recording_path', { filePath: status.file_path }).catch(
                        () => {},
                      );
                      setCopied(true);
                      window.setTimeout(() => setCopied(false), 1200);
                    }}
                    className={`p-1.5 rounded-full cursor-pointer transition ${
                      isLight
                        ? 'text-slate-600 hover:bg-slate-900/[0.07]'
                        : 'text-zinc-300 hover:bg-white/10'
                    }`}
                    title="复制文件路径"
                  >
                    {copied ? (
                      <Check className="w-3.5 h-3.5 text-emerald-500" />
                    ) : (
                      <Copy className="w-3.5 h-3.5" />
                    )}
                  </button>
                </>
              )}
              <button
                onClick={() => invoke('close_recorder_bar').catch(() => {})}
                className={`p-1.5 rounded-full cursor-pointer transition ${
                  isLight
                    ? 'text-slate-500 hover:text-slate-900 hover:bg-slate-900/[0.07]'
                    : 'text-zinc-400 hover:text-zinc-100 hover:bg-white/10'
                }`}
                title="关闭 (Esc)"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>
          </>
        )}

        {status.state === 'error' && (
          <>
            <span className="text-[11px] text-rose-500 truncate">{status.error || '录屏失败'}</span>
            <button
              onClick={() => invoke('close_recorder_bar').catch(() => {})}
              className={`p-1 rounded-full cursor-pointer shrink-0 ${
                isLight
                  ? 'text-slate-500 hover:bg-slate-900/[0.07]'
                  : 'text-zinc-400 hover:bg-white/10'
              }`}
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </>
        )}
      </div>
    </div>
  );
}
