import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  AlertCircle,
  BookOpen,
  Check,
  Copy,
  GripHorizontal,
  Loader2,
  Pin,
  PinOff,
  RotateCw,
  Search,
  Sparkles,
  Volume2,
  X,
} from 'lucide-react';
import type {
  AppSettings,
  DictLookupResult,
  DictSuggestion,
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

export function DictApp() {
  const [theme, setTheme] = useState<ThemeMode>(getInitialThemeFromUrl);
  const [dictHotkey, setDictHotkey] = useState('Alt+3');
  const [input, setInput] = useState('');
  const [result, setResult] = useState<DictLookupResult | null>(null);
  const [suggestions, setSuggestions] = useState<DictSuggestion[]>([]);
  const [history, setHistory] = useState<string[]>([]);
  const [pinned, setPinned] = useState(false);
  const [copied, setCopied] = useState(false);
  const [playingAudio, setPlayingAudio] = useState<'uk' | 'us' | null>(null);
  const [aiLoading, setAiLoading] = useState(false);
  const [aiText, setAiText] = useState<string | null>(null);
  const [aiError, setAiError] = useState<string | null>(null);

  const inputRef = useRef<HTMLInputElement | null>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const pinnedRef = useRef(false);
  pinnedRef.current = pinned;
  const suggestTimerRef = useRef<number | null>(null);

  const isLight = theme === 'light';

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  const refreshHistory = useCallback(() => {
    invoke<string[]>('get_dict_history').then(setHistory).catch(() => {});
  }, []);

  const triggerLookup = useCallback(
    async (raw: string) => {
      const q = raw.trim();
      setSuggestions([]);
      setAiText(null);
      setAiError(null);
      setAiLoading(false);
      if (!q) return;
      setInput(q);
      setResult((prev) => ({
        query: q,
        mode: prev?.mode ?? 'word',
        status: 'loading',
        headword: q,
        phonetic_uk: '',
        phonetic_us: '',
        audio_uk_url: '',
        audio_us_url: '',
        exam_tags: [],
        meanings: [],
        forms: [],
        examples: [],
        sentence_translation: '',
        source_label: '',
        elapsed_ms: 0,
        error: null,
      }));
      try {
        const res = await invoke<DictLookupResult>('dict_lookup', { query: q });
        if (res && res.status !== 'idle') {
          setResult(res);
        }
        refreshHistory();
      } catch (err) {
        setResult({
          query: q,
          mode: 'word',
          status: 'error',
          headword: q,
          phonetic_uk: '',
          phonetic_us: '',
          audio_uk_url: '',
          audio_us_url: '',
          exam_tags: [],
          meanings: [],
          forms: [],
          examples: [],
          sentence_translation: '',
          source_label: '',
          elapsed_ms: 0,
          error: String(err),
        });
      }
    },
    [refreshHistory],
  );

  useEffect(() => {
    let active = true;
    invoke<AppSettings>('get_settings')
      .then((s) => {
        if (!active) return;
        setTheme(s.theme ?? 'light');
        if (s.hotkeys?.dictionary) setDictHotkey(s.hotkeys.dictionary);
      })
      .catch(() => {});
    invoke<boolean>('get_dict_pinned')
      .then((p) => {
        if (active) setPinned(p);
      })
      .catch(() => {});
    refreshHistory();

    const unlisteners: Array<() => void> = [];
    let receivedLiveEvent = false;
    // 先挂载事件监听再拉取最新状态快照，且若拉取返回前已收到实时事件则忽略旧快照，避免极速查词结果被旧 loading 覆盖
    Promise.all([
      listen<DictLookupResult>('dict:result', (e) => {
        if (!active) return;
        receivedLiveEvent = true;
        const next = e.payload;
        setResult(next);
        if (next.query) setInput(next.query);
        if (next.status === 'loading') {
          setAiText(null);
          setAiError(null);
          setAiLoading(false);
          setSuggestions([]);
        } else if (next.status === 'done') {
          refreshHistory();
        }
      }),
      listen('dict:focus-input', () => {
        if (!active) return;
        receivedLiveEvent = true;
        setInput('');
        setSuggestions([]);
        setAiText(null);
        setAiError(null);
        window.setTimeout(() => inputRef.current?.focus(), 30);
      }),
      listen<AppSettings>('settings:updated', (e) => {
        if (!active) return;
        setTheme(e.payload.theme ?? 'light');
        if (e.payload.hotkeys?.dictionary) setDictHotkey(e.payload.hotkeys.dictionary);
      }),
    ])
      .then((fns) => {
        if (!active) {
          fns.forEach((fn) => fn());
          return;
        }
        unlisteners.push(...fns);
      })
      .catch(() => {})
      .finally(() => {
        if (!active || receivedLiveEvent) return;
        invoke<DictLookupResult>('get_latest_dict_result')
          .then((res) => {
            if (!active || receivedLiveEvent) return;
            if (res && res.status !== 'idle') {
              setResult(res);
              if (res.query) setInput(res.query);
            } else {
              inputRef.current?.focus();
            }
          })
          .catch(() => {});
      });

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        invoke('close_dict_window_cmd').catch(() => {});
      }
    };

    let blurTimer: number | null = null;
    const onBlur = () => {
      if (pinnedRef.current) return;
      if (blurTimer) window.clearTimeout(blurTimer);
      blurTimer = window.setTimeout(() => {
        if (document.hasFocus() || pinnedRef.current) return;
        // 焦点切到便签/主界面/迷你栏等 LiteKit 自己的窗口时保持词典打开，
        // 只有真正切到其它软件才按「未置顶失焦自动隐藏」关闭。
        invoke<boolean>('litekit_window_focused')
          .then((litekitFocused) => {
            if (litekitFocused || pinnedRef.current || document.hasFocus()) return;
            invoke('close_dict_window_cmd').catch(() => {});
          })
          .catch(() => {
            if (!document.hasFocus() && !pinnedRef.current) {
              invoke('close_dict_window_cmd').catch(() => {});
            }
          });
      }, 160);
    };
    const onFocus = () => {
      if (blurTimer) {
        window.clearTimeout(blurTimer);
        blurTimer = null;
      }
    };

    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('blur', onBlur);
    window.addEventListener('focus', onFocus);

    return () => {
      active = false;
      if (blurTimer) window.clearTimeout(blurTimer);
      if (suggestTimerRef.current) window.clearTimeout(suggestTimerRef.current);
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('blur', onBlur);
      window.removeEventListener('focus', onFocus);
      unlisteners.forEach((fn) => fn());
    };
  }, [refreshHistory]);

  const handleInputChange = (val: string) => {
    setInput(val);
    if (suggestTimerRef.current) window.clearTimeout(suggestTimerRef.current);
    const trimmed = val.trim();
    if (trimmed.length < 2 || /\s/.test(trimmed)) {
      setSuggestions([]);
      return;
    }
    suggestTimerRef.current = window.setTimeout(() => {
      invoke<DictSuggestion[]>('dict_suggest', { prefix: trimmed })
        .then(setSuggestions)
        .catch(() => setSuggestions([]));
    }, 90);
  };

  const handleTogglePin = async () => {
    const next = !pinned;
    setPinned(next);
    await invoke('set_dict_pinned', { pinned: next }).catch(() => {});
  };

  const handlePlayAudio = (url: string, accent: 'uk' | 'us') => {
    if (!url) return;
    try {
      audioRef.current?.pause();
      const audio = new Audio(url);
      audioRef.current = audio;
      setPlayingAudio(accent);
      audio.onended = () => setPlayingAudio(null);
      audio.onerror = () => setPlayingAudio(null);
      audio.play().catch(() => setPlayingAudio(null));
    } catch {
      setPlayingAudio(null);
    }
  };

  const handleCopySummary = async () => {
    if (!result) return;
    const text =
      result.mode === 'sentence'
        ? result.sentence_translation
        : [
            result.headword,
            ...result.meanings.map((m) => `${m.pos ? `${m.pos} ` : ''}${m.definitions.join('；')}`),
          ]
            .filter(Boolean)
            .join('\n');
    if (!text.trim()) return;
    await navigator.clipboard.writeText(text).catch(() => {});
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1400);
  };

  const handleAiExplain = async () => {
    if (!result || aiLoading) return;
    const targetWord = result.headword || result.query;
    if (!targetWord.trim()) return;
    setAiLoading(true);
    setAiError(null);
    try {
      const text = await invoke<string>('dict_ai_explain', { word: targetWord });
      setAiText(text);
    } catch (err) {
      setAiError(String(err));
    } finally {
      setAiLoading(false);
    }
  };

  const isLoading = result?.status === 'loading';
  const isIdle = !result || result.status === 'idle';

  return (
    <div data-theme={theme} className="w-full h-full bg-transparent">
      <div
        className={`w-full h-full rounded-2xl border flex flex-col overflow-hidden transition-colors duration-200 ${
          isLight
            ? 'bg-[var(--bg-elevated)] border-[var(--border-card)] text-[var(--text-primary)]'
            : 'bg-[var(--bg-elevated)] border-[var(--border-card)] text-[var(--text-primary)]'
        }`}
      >
        {/* 顶部拖拽栏 + 窗口控制 */}
        <div
          onMouseDown={(e) => {
            if (e.button !== 0) return;
            if ((e.target as HTMLElement).closest('button, input')) return;
            getCurrentWindow().startDragging().catch(() => {});
          }}
          className={`h-9 px-3 flex items-center justify-between border-b cursor-grab active:cursor-grabbing shrink-0 ${
            'border-[var(--border-hairline)]'
          }`}
        >
          <div className="flex items-center gap-2 min-w-0">
            <GripHorizontal
              className="w-3.5 h-3.5 shrink-0 text-[var(--text-muted)]"
            />
            <BookOpen className="w-3.5 h-3.5 text-[var(--text-primary)] shrink-0" />
            <span
              className={`text-xs font-semibold truncate ${
                'text-[var(--text-primary)]'
              }`}
            >
              轻量词典
            </span>
            {result?.status === 'done' && result.source_label && (
              <span
                title={result.source_label}
                className="text-[10px] px-1.5 py-0.5 rounded-md truncate tabular-nums bg-[var(--bg-subtle)] text-[var(--text-muted)]"
              >
                {result.source_label}
                {result.elapsed_ms > 0 ? ` · ${result.elapsed_ms}ms` : ''}
              </span>
            )}
          </div>

          <div className="flex items-center gap-0.5 shrink-0">
            <button
              type="button"
              onClick={handleTogglePin}
              className={`p-1 rounded-md cursor-pointer transition ${
                pinned
                  ? 'text-[var(--ink)] bg-[var(--ink-soft)]'
                  : 'text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]'
              }`}
              title={pinned ? '取消钉选（失焦自动隐藏）' : '钉选窗口（保持置顶）'}
            >
              {pinned ? <Pin className="w-3.5 h-3.5" /> : <PinOff className="w-3.5 h-3.5" />}
            </button>

            <button
              type="button"
              onClick={() => invoke('close_dict_window_cmd').catch(() => {})}
              className={`p-1 rounded-md cursor-pointer transition ${
                isLight
                  ? 'text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]'
                  : 'text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]'
              }`}
              title="关闭 (Esc)"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>

        {/* 搜索栏 + 离线前缀联想 */}
        <div className="relative px-3 pt-2.5 pb-2 shrink-0">
          <form
            onSubmit={(e) => {
              e.preventDefault();
              triggerLookup(input);
            }}
            className="relative flex items-center"
          >
            <Search className="w-3.5 h-3.5 text-[var(--text-muted)] absolute left-3 pointer-events-none" />
            <input
              ref={inputRef}
              type="text"
              value={input}
              onChange={(e) => handleInputChange(e.target.value)}
              placeholder="输入中/英文单词或句子，回车查询…"
              className="w-full rounded-lg app-input pl-8 pr-8 py-1.5 text-xs select-text"
            />
            {input && (
              <button
                type="button"
                onClick={() => {
                  setInput('');
                  setSuggestions([]);
                  inputRef.current?.focus();
                }}
                className="absolute right-2 p-1 rounded-md text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                title="清空"
              >
                <X className="w-3 h-3" />
              </button>
            )}
          </form>

          {suggestions.length > 0 && (
            <div
              className={`absolute left-3 right-3 top-full mt-0.5 rounded-xl border p-1 z-30 shadow-xl ${
                isLight
                  ? 'bg-[var(--bg-elevated)] border-[var(--border-card)]'
                  : 'bg-[var(--bg-elevated)] border-[var(--border-card)]'
              }`}
            >
              {suggestions.map((s) => (
                <button
                  key={s.word}
                  type="button"
                  onClick={() => triggerLookup(s.word)}
                  className="w-full px-2.5 py-1.5 rounded-lg text-left flex items-center justify-between gap-2 text-xs hover:bg-[var(--bg-subtle)] transition cursor-pointer"
                >
                  <span className="font-medium text-[var(--text-primary)] shrink-0">{s.word}</span>
                  <span className="text-[11px] text-[var(--text-muted)] truncate">{s.brief}</span>
                </button>
              ))}
            </div>
          )}
        </div>

        {/* 主内容区 */}
        <div className="flex-1 min-h-0 overflow-y-auto px-3.5 pb-3.5 space-y-3 select-text">
          {isIdle && (
            <div className="pt-2 space-y-3">
              {history.length > 0 ? (
                <div className="space-y-2">
                  <div className="text-[11px] font-medium text-[var(--text-muted)]">最近查词</div>
                  <div className="flex flex-wrap gap-1.5">
                    {history.slice(0, 12).map((word) => (
                      <button
                        key={word}
                        type="button"
                        onClick={() => triggerLookup(word)}
                        className="px-2.5 py-1 rounded-lg text-xs app-btn-subtle cursor-pointer"
                      >
                        {word}
                      </button>
                    ))}
                  </div>
                </div>
              ) : (
                <div className="py-12 text-center space-y-1.5">
                  <div className="text-xs text-[var(--text-secondary)]">
                    选中任意软件中的单词按 <kbd className="app-kbd px-1.5 py-0.5 rounded font-mono text-[11px]">{dictHotkey}</kbd> 即可划词查词
                  </div>
                  <div className="text-[11px] text-[var(--text-muted)]">
                    支持英汉/汉英查词、音标发音，长句自动切换为整句翻译
                  </div>
                </div>
              )}
            </div>
          )}

          {isLoading && (
            <div className="py-14 flex items-center justify-center gap-2 text-xs text-[var(--text-secondary)]">
              <Loader2 className="w-4 h-4 animate-spin text-[var(--text-primary)]" />
              正在查询「{result?.query}」…
            </div>
          )}

          {result?.status === 'error' && (
            <div className="py-8 px-3 flex flex-col items-center justify-center gap-2.5 text-center">
              <div className="w-full rounded-lg px-3 py-2.5 app-error-banner text-xs inline-flex items-start justify-center gap-2 text-left">
                <AlertCircle className="w-4 h-4 shrink-0 mt-0.5" />
                <span className="break-words">{result.error || '查询失败'}</span>
              </div>
              <button
                type="button"
                onClick={() => triggerLookup(result.query)}
                className="inline-flex items-center gap-1.5 px-3 py-1 rounded-lg text-xs font-medium app-btn-subtle cursor-pointer select-none"
              >
                <RotateCw className="w-3.5 h-3.5" />
                重试查询
              </button>
            </div>
          )}

          {result?.status === 'done' && result.mode === 'sentence' && (
            <div className="space-y-3 pt-1">
              <div className="space-y-1.5">
                <div className="flex items-center justify-between">
                  <span className="text-[11px] text-[var(--text-muted)] font-medium">译文</span>
                  <button
                    type="button"
                    onClick={handleCopySummary}
                    className="px-2 py-0.5 rounded-md text-[11px] app-btn-subtle inline-flex items-center gap-1 cursor-pointer select-none"
                  >
                    {copied ? (
                      <>
                        <Check className="w-3 h-3 text-[var(--text-primary)]" />
                        已复制
                      </>
                    ) : (
                      <>
                        <Copy className="w-3 h-3" />
                        复制
                      </>
                    )}
                  </button>
                </div>
                <div className="text-sm leading-relaxed whitespace-pre-wrap break-words text-[var(--text-primary)]">
                  {result.sentence_translation}
                </div>
              </div>

              <div className="pt-2.5 border-t border-[var(--border-hairline)] space-y-1">
                <span className="text-[11px] text-[var(--text-muted)]">原文</span>
                <div className="text-xs leading-relaxed whitespace-pre-wrap break-words text-[var(--text-secondary)]">
                  {result.query}
                </div>
              </div>
            </div>
          )}

          {result?.status === 'done' && result.mode === 'word' && (
            <div className="space-y-3 pt-0.5">
              {/* 词头 + 音标 + 发音 + 复制 */}
              <div className="space-y-2">
                <div className="flex items-start justify-between gap-2">
                  <h2 className="text-lg font-bold tracking-tight text-[var(--text-primary)] break-words">
                    {result.headword}
                  </h2>
                  <button
                    type="button"
                    onClick={handleCopySummary}
                    className="shrink-0 px-2 py-1 rounded-lg text-[11px] app-btn-subtle inline-flex items-center gap-1 cursor-pointer select-none"
                    title="复制词条与释义"
                  >
                    {copied ? (
                      <>
                        <Check className="w-3 h-3 text-[var(--text-primary)]" />
                        已复制
                      </>
                    ) : (
                      <>
                        <Copy className="w-3 h-3" />
                        复制
                      </>
                    )}
                  </button>
                </div>

                {/* 英/美音标与发音按钮 */}
                {(result.phonetic_uk ||
                  result.phonetic_us ||
                  result.audio_uk_url ||
                  result.audio_us_url) && (
                  <div className="flex flex-wrap items-center gap-2 text-xs">
                    {(result.phonetic_uk || result.audio_uk_url) && (
                      <button
                        type="button"
                        onClick={() => handlePlayAudio(result.audio_uk_url, 'uk')}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-lg app-btn-subtle text-[11px] cursor-pointer select-none"
                        title="点击播放英式发音"
                      >
                        <Volume2
                          className={`w-3 h-3 ${
                            playingAudio === 'uk' ? 'text-[var(--text-primary)] animate-pulse' : 'text-[var(--text-muted)]'
                          }`}
                        />
                        <span className="text-[var(--text-muted)]">英</span>
                        {result.phonetic_uk && (
                          <span className="font-mono text-[var(--text-secondary)]">
                            /{result.phonetic_uk}/
                          </span>
                        )}
                      </button>
                    )}

                    {(result.phonetic_us || result.audio_us_url) && (
                      <button
                        type="button"
                        onClick={() => handlePlayAudio(result.audio_us_url, 'us')}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-lg app-btn-subtle text-[11px] cursor-pointer select-none"
                        title="点击播放美式发音"
                      >
                        <Volume2
                          className={`w-3 h-3 ${
                            playingAudio === 'us' ? 'text-[var(--text-primary)] animate-pulse' : 'text-[var(--text-muted)]'
                          }`}
                        />
                        <span className="text-[var(--text-muted)]">美</span>
                        {result.phonetic_us && (
                          <span className="font-mono text-[var(--text-secondary)]">
                            /{result.phonetic_us}/
                          </span>
                        )}
                      </button>
                    )}
                  </div>
                )}

                {/* 考纲与星级标签 */}
                {result.exam_tags.length > 0 && (
                  <div className="flex flex-wrap gap-1">
                    {result.exam_tags.map((tag) => (
                      <span
                        key={tag}
                        className={`text-[10px] font-medium px-1.5 py-0.5 rounded-md ${
                          'bg-[var(--bg-subtle)] text-[var(--text-secondary)] border border-[var(--border-card)]'
                        }`}
                      >
                        {tag}
                      </span>
                    ))}
                  </div>
                )}
              </div>

              {/* 分词性释义 */}
              {result.meanings.length > 0 && (
                <div className="space-y-1.5 pt-1">
                  {result.meanings.map((m, idx) => (
                    <div key={`${m.pos}-${idx}`} className="flex items-baseline gap-2 text-xs leading-relaxed">
                      {m.pos && (
                        <span
                          className={`shrink-0 font-mono text-[11px] font-semibold min-w-[28px] ${
                            'text-[var(--text-muted)]'
                          }`}
                        >
                          {m.pos}
                        </span>
                      )}
                      <span className="text-[var(--text-primary)] break-words">
                        {m.definitions.join('；')}
                      </span>
                    </div>
                  ))}
                </div>
              )}

              {/* 词态变换（可点击跳转查原型/变形） */}
              {result.forms.length > 0 && (
                <div className="pt-2 border-t border-[var(--border-hairline)] flex flex-wrap items-center gap-1.5">
                  {result.forms.map((f, idx) => (
                    <button
                      key={`${f.label}-${f.value}-${idx}`}
                      type="button"
                      onClick={() => triggerLookup(f.value)}
                      className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] bg-[var(--bg-subtle)] hover:bg-[var(--bg-subtle-hover)] transition cursor-pointer"
                      title={`点击查询 ${f.value}`}
                    >
                      <span className="text-[var(--text-muted)]">{f.label}</span>
                      <span className="font-medium text-[var(--text-primary)]">{f.value}</span>
                    </button>
                  ))}
                </div>
              )}

              {/* 双语例句 */}
              {result.examples.length > 0 && (
                <div className="pt-2 border-t border-[var(--border-hairline)] space-y-2">
                  <div className="text-[11px] font-medium text-[var(--text-muted)]">双语例句</div>
                  <div className="space-y-2">
                    {result.examples.map((ex, idx) => (
                      <div
                        key={idx}
                        className="rounded-xl px-2.5 py-2 bg-[var(--bg-subtle)] space-y-0.5 text-xs leading-relaxed"
                      >
                        <div className="text-[var(--text-primary)]">{ex.en}</div>
                        {ex.zh && <div className="text-[var(--text-secondary)]">{ex.zh}</div>}
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {/* 按需 AI 详解 */}
              <div className="pt-2 border-t border-[var(--border-hairline)] space-y-2">
                {!aiText && (
                  <button
                    type="button"
                    disabled={aiLoading}
                    onClick={handleAiExplain}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[11px] font-medium app-btn-subtle disabled:opacity-60 cursor-pointer select-none"
                  >
                    {aiLoading ? (
                      <Loader2 className="w-3.5 h-3.5 animate-spin text-[var(--text-primary)]" />
                    ) : (
                      <Sparkles className="w-3.5 h-3.5 text-[var(--text-primary)]" />
                    )}
                    {aiLoading ? 'AI 解析中…' : 'AI 语境与词根详解'}
                  </button>
                )}

                {aiError && (
                  <div className="rounded-lg px-2.5 py-2 app-error-banner text-[11px] flex items-center justify-between gap-2">
                    <span className="inline-flex items-start gap-1.5 min-w-0">
                      <AlertCircle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                      <span className="break-words">{aiError}</span>
                    </span>
                    <button
                      type="button"
                      onClick={handleAiExplain}
                      className="shrink-0 underline cursor-pointer font-medium"
                    >
                      重试
                    </button>
                  </div>
                )}

                {aiText && (
                  <div className="rounded-xl p-2.5 bg-[var(--bg-subtle)] space-y-1">
                    <div className="flex items-center gap-1 text-[11px] font-medium text-[var(--text-primary)]">
                      <Sparkles className="w-3 h-3" />
                      AI 详解
                    </div>
                    <div className="text-xs leading-relaxed whitespace-pre-wrap break-words text-[var(--text-primary)]">
                      {aiText}
                    </div>
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
