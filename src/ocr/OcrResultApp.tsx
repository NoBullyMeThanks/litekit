import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { Check, Copy, GripHorizontal, Loader2, ScanText, X } from 'lucide-react';
import type { AppSettings, OcrResultPayload, ThemeMode } from '../shared/types';

export function OcrResultApp() {
  const [data, setData] = useState<OcrResultPayload | null>(null);
  const [copiedKey, setCopiedKey] = useState<'trans' | 'src' | null>(null);
  const [theme, setTheme] = useState<ThemeMode>('dark');

  const isLight = theme === 'light';

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  useEffect(() => {
    invoke<AppSettings>('get_settings')
      .then((s) => setTheme(s.theme ?? 'dark'))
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
      setTheme(e.payload.theme ?? 'dark');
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
    await invoke('close_ocr_result').catch(() => {});
    await invoke('start_ocr_selector', { hideSettings: false }).catch(() => {});
  };

  const isLoading = !data || data.status === 'loading';
  const hasTranslation = Boolean(data?.translated_text?.trim());
  const hasSource = Boolean(data?.source_text?.trim());

  return (
    <div data-theme={theme} className="w-full h-full p-1.5">
      <div
        className={`w-full h-full rounded-2xl border backdrop-blur-xl shadow-2xl flex flex-col overflow-hidden transition-colors duration-200 ${
          isLight
            ? 'bg-white/95 border-slate-900/12 text-slate-900'
            : 'bg-[#0e1015]/94 border-white/14 text-zinc-100'
        }`}
      >
        {/* 顶栏与主体同色融合 */}
        <div
          onMouseDown={(e) => {
            if ((e.target as HTMLElement).closest('button')) return;
            getCurrentWindow().startDragging().catch(() => {});
          }}
          className={`h-9 px-3 flex items-center justify-between border-b cursor-grab active:cursor-grabbing shrink-0 ${
            isLight ? 'border-slate-900/[0.07]' : 'border-white/[0.07]'
          }`}
        >
          <div className="flex items-center gap-2 min-w-0">
            <GripHorizontal
              className={`w-3.5 h-3.5 shrink-0 ${isLight ? 'text-slate-400' : 'text-zinc-500'}`}
            />
            <span
              className={`text-xs font-medium truncate ${
                isLight ? 'text-slate-800' : 'text-zinc-200'
              }`}
            >
              OCR 翻译
            </span>
            {data?.status === 'done' && data.elapsed_ms > 0 && (
              <span
                className={`text-[10px] font-mono shrink-0 ${
                  isLight ? 'text-slate-400' : 'text-zinc-500'
                }`}
              >
                {data.elapsed_ms} ms
              </span>
            )}
          </div>

          <div className="flex items-center gap-1">
            <button
              onClick={handleReselect}
              className={`px-2 py-1 rounded-md text-[11px] inline-flex items-center gap-1 cursor-pointer transition ${
                isLight
                  ? 'text-slate-600 hover:bg-slate-900/[0.06] hover:text-slate-900'
                  : 'text-zinc-300 hover:bg-white/10'
              }`}
              title="重新框选 (Alt+O)"
            >
              <ScanText className="w-3 h-3 text-cyan-500" />
              重选
            </button>
            <button
              onClick={() => invoke('close_ocr_result').catch(() => {})}
              className={`p-1 rounded-md cursor-pointer transition ${
                isLight
                  ? 'text-slate-500 hover:text-slate-900 hover:bg-slate-900/[0.06]'
                  : 'text-zinc-400 hover:text-zinc-100 hover:bg-white/10'
              }`}
              title="关闭 (Esc)"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>

        {/* 内容区 */}
        <div className="flex-1 overflow-y-auto px-3.5 py-3 space-y-3 select-text">
          {isLoading ? (
            <div
              className={`h-full flex items-center justify-center gap-2 text-xs ${
                isLight ? 'text-slate-500' : 'text-zinc-400'
              }`}
            >
              <Loader2 className="w-4 h-4 animate-spin text-cyan-500" />
              正在本地识别与翻译...
            </div>
          ) : (
            <>
              {data.error && !hasSource && (
                <div
                  className={`h-full flex items-center justify-center text-xs text-center px-4 ${
                    isLight ? 'text-slate-500' : 'text-zinc-400'
                  }`}
                >
                  {data.error}
                </div>
              )}

              {hasTranslation && (
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between">
                    <span className="text-[11px] text-cyan-500 font-medium">译文</span>
                    <button
                      onClick={() => handleCopy(data.translated_text, 'trans')}
                      className={`px-2 py-0.5 rounded-md text-[11px] inline-flex items-center gap-1 cursor-pointer transition select-none ${
                        isLight
                          ? 'bg-slate-900/[0.06] hover:bg-slate-900/[0.11] text-slate-700'
                          : 'bg-white/[0.07] hover:bg-white/[0.13] text-zinc-200'
                      }`}
                    >
                      {copiedKey === 'trans' ? (
                        <>
                          <Check className="w-3 h-3 text-emerald-500" />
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
                  <div
                    className={`text-sm leading-relaxed whitespace-pre-wrap break-words ${
                      isLight ? 'text-slate-900' : 'text-zinc-50'
                    }`}
                  >
                    {data.translated_text}
                  </div>
                </div>
              )}

              {hasSource && (
                <div
                  className={`space-y-1.5 ${
                    hasTranslation
                      ? isLight
                        ? 'pt-2.5 border-t border-slate-900/[0.07]'
                        : 'pt-2.5 border-t border-white/[0.07]'
                      : ''
                  }`}
                >
                  <div className="flex items-center justify-between">
                    <span
                      className={`text-[11px] font-medium ${
                        isLight ? 'text-slate-500' : 'text-zinc-400'
                      }`}
                    >
                      {hasTranslation ? '原文' : '识别文本'}
                    </span>
                    <button
                      onClick={() => handleCopy(data.source_text, 'src')}
                      className={`px-2 py-0.5 rounded-md text-[11px] inline-flex items-center gap-1 cursor-pointer transition select-none ${
                        isLight
                          ? 'bg-slate-900/[0.06] hover:bg-slate-900/[0.11] text-slate-700'
                          : 'bg-white/[0.07] hover:bg-white/[0.13] text-zinc-300'
                      }`}
                    >
                      {copiedKey === 'src' ? (
                        <>
                          <Check className="w-3 h-3 text-emerald-500" />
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
                        ? isLight
                          ? 'text-xs text-slate-500'
                          : 'text-xs text-zinc-400'
                        : isLight
                          ? 'text-sm text-slate-900'
                          : 'text-sm text-zinc-100'
                    }`}
                  >
                    {data.source_text}
                  </div>
                </div>
              )}

              {data.error && hasSource && (
                <div className="text-[11px] text-amber-500 pt-1">{data.error}</div>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
