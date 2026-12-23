import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  AlertCircle,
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
  const [theme, setTheme] = useState<ThemeMode>(getInitialThemeFromUrl);

  useEffect(() => {
    invoke<AppSettings>('get_settings')
      .then((s) => setTheme(s.theme ?? 'light'))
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
      setTheme(e.payload.theme ?? 'light');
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
        className={`w-full h-full rounded-full border px-3 flex items-center justify-between gap-2 cursor-grab active:cursor-grabbing transition-colors duration-200 ${
          'bg-[var(--bg-elevated)] border-[var(--border-card)] text-[var(--text-primary)]'
        }`}
      >
        {(status.state === 'recording' || status.state === 'paused') && (
          <>
            <div className="flex items-center gap-2 min-w-0">
              <GripVertical
                className="w-3.5 h-3.5 shrink-0 text-[var(--text-muted)]"
              />
              <span
                className={`w-2.5 h-2.5 rounded-full shrink-0 ${
                  status.state === 'paused'
                    ? 'bg-[var(--text-muted)]'
                    : 'bg-[var(--ink)] animate-pulse'
                }`}
              />
              <span
                className={`text-xs font-mono font-medium tabular-nums ${
                  'text-[var(--text-primary)]'
                }`}
              >
                {formatTimer(status.elapsed_sec)}
              </span>
              <span
                className={`px-1.5 py-0.5 rounded text-[10px] font-mono uppercase ${
                  'bg-[var(--bg-subtle)] text-[var(--text-secondary)]'
                }`}
              >
                {status.format}
              </span>
            </div>

            <div className="flex items-center gap-1">
              <button
                onClick={() => invoke('toggle_recording_pause').catch(() => {})}
                className="p-1.5 rounded-full cursor-pointer transition text-[var(--text-secondary)] hover:bg-[var(--bg-subtle)]"
                title={status.state === 'paused' ? '继续录制' : '暂停'}
              >
                {status.state === 'paused' ? (
                  <Play className="w-3.5 h-3.5 fill-current text-[var(--text-primary)]" />
                ) : (
                  <Pause className="w-3.5 h-3.5" />
                )}
              </button>
              <button
                onClick={() => invoke('stop_screen_recording').catch(() => {})}
                className="px-2.5 py-1 rounded-full bg-[var(--ink)] hover:bg-[var(--ink)] text-[var(--ink-contrast)] text-xs font-medium inline-flex items-center gap-1 cursor-pointer transition"
                title="停止并保存 (Alt+5)"
              >
                <Square className="w-3 h-3 fill-current" />
                停止
              </button>
            </div>
          </>
        )}

        {status.state === 'saving' && (
          <div
            className="w-full flex items-center justify-center gap-2 text-xs text-[var(--text-secondary)]"
          >
            <Loader2 className="w-3.5 h-3.5 animate-spin text-[var(--text-primary)]" />
            正在封装 {status.format.toUpperCase()}...
          </div>
        )}

        {status.state === 'done' && (
          <>
            <div className="flex items-center gap-1.5 min-w-0 text-xs text-[var(--text-primary)] font-medium">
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
                      'bg-[var(--bg-subtle)] hover:bg-[var(--bg-subtle-hover)] text-[var(--text-secondary)]'
                    }`}
                    title="在文件夹中定位"
                  >
                    <FolderOpen className="w-3 h-3 text-[var(--text-primary)]" />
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
                      'text-[var(--text-secondary)] hover:bg-[var(--bg-subtle)]'
                    }`}
                    title="复制文件路径"
                  >
                    {copied ? (
                      <Check className="w-3.5 h-3.5 text-[var(--text-primary)]" />
                    ) : (
                      <Copy className="w-3.5 h-3.5" />
                    )}
                  </button>
                </>
              )}
              <button
                onClick={() => invoke('close_recorder_bar').catch(() => {})}
                className={`p-1.5 rounded-full cursor-pointer transition ${
                  'text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]'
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
            <span className="inline-flex items-center gap-1.5 min-w-0 text-[11px] text-[var(--danger)] font-medium">
              <AlertCircle className="w-3.5 h-3.5 shrink-0" />
              <span className="truncate">{status.error || '录屏失败'}</span>
            </span>
            <button
              onClick={() => invoke('close_recorder_bar').catch(() => {})}
              aria-label="关闭"
              className="p-1 rounded-full cursor-pointer shrink-0 text-[var(--text-muted)] hover:bg-[var(--bg-subtle)]"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </>
        )}
      </div>
    </div>
  );
}
