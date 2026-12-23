import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { AlertCircle, Check, Copy, GripHorizontal, Loader2, ScanText, X } from 'lucide-react';
import type { AppSettings, OcrResultPayload, ThemeMode } from '../shared/types';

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

export function OcrResultApp() {
  const [data, setData] = useState<OcrResultPayload | null>(null);
  const [copiedKey, setCopiedKey] = useState<'trans' | 'src' | null>(null);
  const [theme, setTheme] = useState<ThemeMode>(getInitialThemeFromUrl);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  useEffect(() => {
    invoke<AppSettings>('get_settings')
      .then((s) => setTheme(s.theme ?? 'light'))
      .catch(() => {});

    invoke<OcrResultPayload | null>('get_ocr_result')
      .then((res) => {
        if (res) setData(res);
      })
      .catch(() => {});

    const unlistenResult = listen<OcrResultPayload>('ocr:result', (e) => {
      setData(e.payload);
      setCopiedKey(null);
    });
    const unlistenSettings = listen<AppSettings>('settings:updated', (e) => {
      setTheme(e.payload.theme ?? 'light');
    });

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        invoke('close_ocr_result').catch(() => {});
      }
    };
    window.addEventListener('keydown', onKeyDown);

    return () => {
      window.removeEventListener('keydown', onKeyDown);
      unlistenResult.then((fn) => fn());
      unlistenSettings.then((fn) => fn());
    };
  }, []);

  const handleCopy = async (text: string, key: 'trans' | 'src') => {
    if (!text.trim()) return;
    try {
      await invoke('copy_ocr_text', { text });
      setCopiedKey(key);
      window.setTimeout(() => setCopiedKey(null), 1500);
    } catch {}
  };

  const handleReselect = async () => {
    await invoke('start_ocr_selector', { hideSettings: false }).catch(() => {});
  };

  const isLoading = !data || data.status === 'loading';
  const hasTranslation = Boolean(data?.translated_text?.trim());
  const hasSource = Boolean(data?.source_text?.trim());

  return (
    <div data-theme={theme} className="w-full h-full p-1.5">
      <div className="w-full h-full rounded-2xl border flex flex-col overflow-hidden transition-colors duration-200 bg-[var(--bg-elevated)] border-[var(--border-card)] text-[var(--text-primary)]">
        {/* 顶栏与主体同色融合 */}
        <div
          onMouseDown={(e) => {
            if ((e.target as HTMLElement).closest('button')) return;
            getCurrentWindow().startDragging().catch(() => {});
          }}
          className="h-9 px-3 flex items-center justify-between border-b border-[var(--border-hairline)] cursor-grab active:cursor-grabbing shrink-0"
        >
          <div className="flex items-center gap-2 min-w-0">
            <GripHorizontal className="w-3.5 h-3.5 shrink-0 text-[var(--text-muted)]" />
            <span className="text-xs font-medium truncate text-[var(--text-primary)]">
              OCR 翻译
            </span>
            {data?.status === 'done' && data.elapsed_ms > 0 && (
              <span className="text-[10px] font-mono tabular-nums shrink-0 text-[var(--text-muted)]">
                {data.elapsed_ms} ms
              </span>
            )}
          </div>

          <div className="flex items-center gap-1">
            <button
              onClick={handleReselect}
              className="px-2 py-1 rounded-md text-[11px] inline-flex items-center gap-1 cursor-pointer transition text-[var(--text-secondary)] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]"
              title="重新框选截图识字"
            >
              <ScanText className="w-3 h-3 text-[var(--text-primary)]" />
              重选
            </button>
            <button
              onClick={() => invoke('close_ocr_result').catch(() => {})}
              className="p-1 rounded-md cursor-pointer transition text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]"
              title="关闭 (Esc)"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>

        {/* 内容区 */}
        <div className="flex-1 overflow-y-auto px-3.5 py-3 space-y-3 select-text">
          {isLoading ? (
            <div className="h-full flex items-center justify-center gap-2 text-xs text-[var(--text-secondary)]">
              <Loader2 className="w-4 h-4 animate-spin text-[var(--text-primary)]" />
              正在本地识别与翻译...
            </div>
          ) : (
            <>
              {data.error && !hasSource && (
                <div className="h-full flex flex-col items-center justify-center gap-2.5 px-3 text-center">
                  <div className="w-full rounded-lg px-3 py-2.5 app-error-banner text-xs inline-flex items-start justify-center gap-2 text-left">
                    <AlertCircle className="w-4 h-4 shrink-0 mt-0.5" />
                    <span className="break-words">{data.error}</span>
                  </div>
                  <button
                    type="button"
                    onClick={handleReselect}
                    className="px-3 py-1 rounded-lg text-xs font-medium app-btn-subtle inline-flex items-center gap-1.5 cursor-pointer select-none"
                  >
                    <ScanText className="w-3.5 h-3.5" />
                    重新框选
                  </button>
                </div>
              )}

              {hasTranslation && (
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between">
                    <span className="text-[11px] text-[var(--text-muted)] font-medium">译文</span>
                    <button
                      onClick={() => handleCopy(data.translated_text, 'trans')}
                      className="px-2 py-0.5 rounded-md text-[11px] inline-flex items-center gap-1 cursor-pointer transition select-none bg-[var(--bg-subtle)] hover:bg-[var(--bg-subtle-hover)] text-[var(--text-secondary)]"
                    >
                      {copiedKey === 'trans' ? (
                        <>
                          <Check className="w-3 h-3 text-[var(--text-primary)]" />
                          已复制
                        </>
                      ) : (
                        <>
                          <Copy className="w-3 h-3" />
                          复制译文
                        </>
                      )}
                    </button>
                  </div>
                  <div className="text-sm leading-relaxed whitespace-pre-wrap break-words text-[var(--text-primary)]">
                    {data.translated_text}
                  </div>
                </div>
              )}

              {hasSource && (
                <div
                  className={`space-y-1.5 ${
                    hasTranslation ? 'pt-2.5 border-t border-[var(--border-hairline)]' : ''
                  }`}
                >
                  <div className="flex items-center justify-between">
                    <span className="text-[11px] font-medium text-[var(--text-muted)]">
                      {hasTranslation ? '原文' : '识别文本'}
                    </span>
                    <button
                      onClick={() => handleCopy(data.source_text, 'src')}
                      className="px-2 py-0.5 rounded-md text-[11px] inline-flex items-center gap-1 cursor-pointer transition select-none bg-[var(--bg-subtle)] hover:bg-[var(--bg-subtle-hover)] text-[var(--text-secondary)]"
                    >
                      {copiedKey === 'src' ? (
                        <>
                          <Check className="w-3 h-3 text-[var(--text-primary)]" />
                          已复制
                        </>
                      ) : (
                        <>
                          <Copy className="w-3 h-3" />
                          复制原文
                        </>
                      )}
                    </button>
                  </div>
                  <div
                    onDoubleClick={() => {
                      const sel = window.getSelection()?.toString().trim() ?? '';
                      if (sel) {
                        invoke('open_dict_window_cmd', { initialQuery: sel }).catch(() => {});
                      }
                    }}
                    title="双击任意单词直接查词"
                    className={`whitespace-pre-wrap break-words leading-relaxed ${
                      hasTranslation
                        ? 'text-xs text-[var(--text-secondary)]'
                        : 'text-sm text-[var(--text-primary)]'
                    }`}
                  >
                    {data.source_text}
                  </div>
                </div>
              )}

              {data.error && hasSource && (
                <div className="rounded-lg px-2.5 py-2 app-error-banner text-[11px] flex items-start gap-1.5">
                  <AlertCircle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                  <span className="break-words">{data.error}</span>
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
