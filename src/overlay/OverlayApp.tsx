import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { LogicalPosition, LogicalSize, getCurrentWindow } from '@tauri-apps/api/window';
import {
  GripHorizontal,
  Languages,
  Lock,
  Minus,
  Plus,
  Settings,
  Square,
  Unlock,
} from 'lucide-react';
import type { AppSettings, OverlayStyleConfig, SubtitleLine } from '../shared/types';

const OVERLAY_WIDTH = 780;
const IDLE_FADE_MS = 4000;
const FADE_DURATION_MS = 350;

const DEFAULT_STYLE: OverlayStyleConfig = {
  bilingual: true,
  font_size: 20,
  bg_opacity: 0.72,
  max_lines: 1,
  click_through: false,
  show_audio_meter: true,
};

function computeOverlayHeight(fontSize: number, bilingual: boolean): number {
  const fs = Math.min(36, Math.max(14, fontSize));
  if (bilingual) {
    return Math.min(210, Math.max(118, Math.round(fs * 4.3 + 54)));
  }
  return Math.min(160, Math.max(88, Math.round(fs * 2.9 + 46)));
}

function isUntranslatedForeign(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed) return false;
  const kanaOrHangul = (
    trimmed.match(/[\u3040-\u30FF\u31F0-\u31FF\uFF66-\uFF9F\uAC00-\uD7AF\u1100-\u11FF\u3130-\u318F]/g) ?? []
  ).length;
  if (kanaOrHangul >= 2) return true;
  const latin = (trimmed.match(/[A-Za-z]/g) ?? []).length;
  const cjk = (trimmed.match(/[\u4E00-\u9FFF]/g) ?? []).length;
  if (latin >= 2 && cjk === 0) return true;
  return latin >= 6 && latin > cjk * 2;
}

export function OverlayApp() {
  const [activeLine, setActiveLine] = useState<SubtitleLine | null>(null);
  const [fadingOut, setFadingOut] = useState(false);
  const [initialHint, setInitialHint] = useState(true);
  const [style, setStyle] = useState<OverlayStyleConfig>(DEFAULT_STYLE);
  const [settingsLoaded, setSettingsLoaded] = useState(false);
  const [clickThrough, setClickThrough] = useState(false);
  const [audioLevel, setAudioLevel] = useState(0);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [hovered, setHovered] = useState(false);

  const settingsRef = useRef<AppSettings | null>(null);
  const styleRef = useRef<OverlayStyleConfig>(DEFAULT_STYLE);
  styleRef.current = style;
  const appliedHeightRef = useRef<number | null>(null);
  const idleTimerRef = useRef<number | null>(null);
  const clearTimerRef = useRef<number | null>(null);
  const latestDisplayedLineRef = useRef<SubtitleLine | null>(null);

  const clearTimers = () => {
    if (idleTimerRef.current !== null) {
      window.clearTimeout(idleTimerRef.current);
      idleTimerRef.current = null;
    }
    if (clearTimerRef.current !== null) {
      window.clearTimeout(clearTimerRef.current);
      clearTimerRef.current = null;
    }
  };

  const scheduleAutoFade = (delayMs: number) => {
    clearTimers();
    idleTimerRef.current = window.setTimeout(() => {
      setFadingOut(true);
      clearTimerRef.current = window.setTimeout(() => {
        setActiveLine(null);
        setFadingOut(false);
      }, FADE_DURATION_MS);
    }, delayMs);
  };

  // 初次打开时短暂展示“监听中…”定位提示，2.5 秒后自动隐去避免遮挡视频
  useEffect(() => {
    const t = window.setTimeout(() => setInitialHint(false), 2500);
    return () => window.clearTimeout(t);
  }, []);

  // 根据字号和双语/仅译文模式同步紧凑窗口高度（锚定底边不动，禁止用户自由拉大）
  useEffect(() => {
    if (!settingsLoaded) return;
    const targetH = computeOverlayHeight(style.font_size, style.bilingual);
    const prevH = appliedHeightRef.current;
    if (prevH === targetH) return;
    appliedHeightRef.current = targetH;

    const win = getCurrentWindow();
    (async () => {
      try {
        if (prevH !== null) {
          const [pos, scale] = await Promise.all([win.outerPosition(), win.scaleFactor()]);
          const logicalX = pos.x / scale;
          const logicalY = pos.y / scale;
          const deltaH = targetH - prevH;
          await win.setSize(new LogicalSize(OVERLAY_WIDTH, targetH));
          await win.setPosition(new LogicalPosition(logicalX, Math.max(20, logicalY - deltaH)));
        } else {
          await win.setSize(new LogicalSize(OVERLAY_WIDTH, targetH));
        }
      } catch {
        // 忽略窗口关闭瞬间的竞态异常
      }
    })();
  }, [settingsLoaded, style.font_size, style.bilingual]);

  useEffect(() => {
    invoke<AppSettings>('get_settings')
      .then((s) => {
        settingsRef.current = s;
        setStyle(s.overlay);
        setClickThrough(s.overlay.click_through);
        setSettingsLoaded(true);
      })
      .catch(() => {
        setSettingsLoaded(true);
      });

    const unlisteners: Array<() => void> = [];

    listen<SubtitleLine>('subtitle:line', (event) => {
      const incoming = event.payload;
      const curStyle = styleRef.current;
      const incomingBad =
        !incoming.translated_text.trim() || isUntranslatedForeign(incoming.translated_text);

      // “仅译文”模式下若本次消息无合格中文译文，静默忽略不刷新，绝不闪现英文
      if (!curStyle.bilingual && incomingBad) {
        return;
      }

      // 迟到的译文沿用原文时间，即使浮窗已经淡出，也不能让旧句重新上屏。
      const latest = latestDisplayedLineRef.current;
      if (
        latest &&
        (incoming.timestamp_ms < latest.timestamp_ms ||
          (incoming.timestamp_ms === latest.timestamp_ms && incoming.segment_id < latest.segment_id))
      ) {
        return;
      }
      latestDisplayedLineRef.current = incoming;

      setErrorMsg(null);
      setInitialHint(false);
      setFadingOut(false);

      setActiveLine((prev) => {
        if (prev && prev.segment_id === incoming.segment_id) {
          const prevGood =
            prev.translated_text.trim().length > 0 && !isUntranslatedForeign(prev.translated_text);
          const merged =
            incomingBad && prevGood
              ? { ...incoming, translated_text: prev.translated_text }
              : incoming;
          if (
            merged.source_text === prev.source_text &&
            merged.translated_text === prev.translated_text &&
            merged.is_translating === prev.is_translating
          ) {
            return prev;
          }
          return merged;
        }
        return incoming;
      });

      // 视频暂停或超过 4 秒无新字幕时自动柔和淡出并清空
      scheduleAutoFade(IDLE_FADE_MS);
    }).then((fn) => unlisteners.push(fn));

    listen<number>('subtitle:audio-level', (event) => {
      setAudioLevel(Math.min(1, event.payload * 8));
    }).then((fn) => unlisteners.push(fn));

    listen<string>('subtitle:error', (event) => {
      setErrorMsg(event.payload);
      setFadingOut(false);
    }).then((fn) => unlisteners.push(fn));

    listen<boolean>('overlay:click-through', (event) => {
      setClickThrough(event.payload);
    }).then((fn) => unlisteners.push(fn));

    listen<AppSettings>('settings:updated', (event) => {
      settingsRef.current = event.payload;
      setStyle(event.payload.overlay);
      setClickThrough(event.payload.overlay.click_through);
    }).then((fn) => unlisteners.push(fn));

    return () => {
      clearTimers();
      unlisteners.forEach((fn) => fn());
    };
  }, []);

  const persistStyle = async (patch: Partial<OverlayStyleConfig>) => {
    const nextStyle = { ...style, ...patch };
    setStyle(nextStyle);
    if (settingsRef.current) {
      const updated: AppSettings = {
        ...settingsRef.current,
        overlay: nextStyle,
      };
      settingsRef.current = updated;
      await invoke('save_settings', { newSettings: updated }).catch(() => {});
    }
  };

  const handleStartDrag = (e: React.MouseEvent) => {
    if (clickThrough || e.button !== 0) return;
    getCurrentWindow().startDragging().catch(() => {});
  };

  const validActiveLine =
    settingsLoaded &&
    activeLine &&
    (style.bilingual ||
      (activeLine.translated_text.trim().length > 0 &&
        !isUntranslatedForeign(activeLine.translated_text)))
      ? activeLine
      : null;

  const showControls = !clickThrough && hovered;
  const hasVisibleContent = Boolean(errorMsg || validActiveLine || initialHint || showControls);
  const cardOpacityClass = !hasVisibleContent
    ? 'opacity-0'
    : fadingOut && !showControls && !errorMsg
      ? 'opacity-0'
      : 'opacity-100';

  const bgStyle = {
    backgroundColor: `rgba(9, 9, 11, ${style.bg_opacity.toFixed(2)})`,
  };

  return (
    <div
      className="relative w-full h-full p-0.5 select-none"
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
    >
      {/* 紧凑单句影视字幕条：去除了高 GPU 开销的 60fps 背景模糊回读，超过 4 秒无语音柔和淡出清空 */}
      <div
        style={bgStyle}
        className={`relative w-full h-full rounded-2xl overflow-hidden flex flex-col border transition-all duration-300 ${cardOpacityClass} ${
          clickThrough
            ? 'border-transparent'
            : hovered
              ? 'border-white/25'
              : 'border-white/10'
        }`}
      >
        {/* 悬停极简控制条（叠加在顶部不撑高窗口，离开立即收起） */}
        <div
          className={`absolute top-0 inset-x-0 z-20 flex items-center justify-between px-3 py-1 text-xs text-zinc-300 bg-black/75 border-b border-white/10 transition-opacity duration-200 ${
            showControls ? 'opacity-100' : 'opacity-0 pointer-events-none'
          }`}
        >
          <div
            className="flex items-center gap-2 cursor-move pr-4 flex-1 min-w-0"
            onMouseDown={handleStartDrag}
            title="按住拖动字幕位置"
          >
            <GripHorizontal className="w-3.5 h-3.5 text-zinc-400 shrink-0" />
            <span className="font-medium text-zinc-200 tracking-wide truncate">LiteKit</span>
            {style.show_audio_meter && (
              <div className="flex items-end gap-0.5 h-3 ml-0.5 shrink-0" title="系统音频捕获电平">
                {[0.25, 0.55, 0.85].map((thresh, idx) => (
                  <span
                    key={idx}
                    className="w-1 rounded-full transition-all duration-75"
                    style={{
                      height: `${Math.max(25, Math.min(100, audioLevel * 100 * (1 + idx * 0.2)))}%`,
                      backgroundColor: audioLevel >= thresh * 0.2 ? '#22d3ee' : '#52525b',
                    }}
                  />
                ))}
              </div>
            )}
          </div>

          <div className="flex items-center gap-1 shrink-0">
            <button
              onClick={() => persistStyle({ bilingual: !style.bilingual })}
              className={`px-2 py-0.5 rounded-md flex items-center gap-1 transition cursor-pointer ${
                style.bilingual
                  ? 'bg-indigo-500/30 text-indigo-200'
                  : 'hover:bg-white/10 text-zinc-400'
              }`}
              title="切换双语 / 仅译文显示"
            >
              <Languages className="w-3 h-3" />
              <span>{style.bilingual ? '双语' : '仅译文'}</span>
            </button>

            <button
              onClick={() => persistStyle({ font_size: Math.max(14, style.font_size - 2) })}
              className="p-1 rounded-md hover:bg-white/10 text-zinc-300 cursor-pointer"
              title="缩小字号"
            >
              <Minus className="w-3 h-3" />
            </button>
            <button
              onClick={() => persistStyle({ font_size: Math.min(36, style.font_size + 2) })}
              className="p-1 rounded-md hover:bg-white/10 text-zinc-300 cursor-pointer"
              title="放大字号"
            >
              <Plus className="w-3 h-3" />
            </button>

            <button
              onClick={() => invoke('set_click_through', { enabled: !clickThrough })}
              className="p-1 rounded-md hover:bg-white/10 text-amber-300 cursor-pointer"
              title="锁定鼠标穿透 (Alt+L 解锁)"
            >
              {clickThrough ? <Lock className="w-3 h-3" /> : <Unlock className="w-3 h-3" />}
            </button>

            <button
              onClick={() => invoke('open_settings_window')}
              className="p-1 rounded-md hover:bg-white/10 text-zinc-300 cursor-pointer"
              title="打开设置"
            >
              <Settings className="w-3 h-3" />
            </button>

            <button
              onClick={() => invoke('stop_subtitle')}
              className="p-1 rounded-md hover:bg-red-500/30 text-red-300 cursor-pointer"
              title="停止实时字幕 (Alt+S)"
            >
              <Square className="w-3 h-3 fill-current" />
            </button>
          </div>
        </div>

        {/* 单句居中字幕主区域 */}
        <div
          onMouseDown={handleStartDrag}
          className={`flex-1 min-h-0 px-5 py-2 flex flex-col items-center justify-center text-center ${
            clickThrough ? '' : 'cursor-move'
          }`}
        >
          {errorMsg ? (
            <div className="w-full flex items-center justify-between gap-3 text-sm text-amber-200 subtitle-shadow">
              <span className="truncate">⚠ {errorMsg}</span>
              {!clickThrough && (
                <button
                  onMouseDown={(e) => e.stopPropagation()}
                  onClick={() => invoke('open_settings_window')}
                  className="shrink-0 px-2.5 py-1 rounded bg-white/15 hover:bg-white/25 text-xs text-white cursor-pointer"
                >
                  模型管理
                </button>
              )}
            </div>
          ) : validActiveLine ? (
            <div className="w-full leading-snug">
              {settingsLoaded && style.bilingual && (
                <div
                  className="text-zinc-300/90 font-normal subtitle-shadow line-clamp-2"
                  style={{
                    fontSize: `${Math.max(12, Math.round(style.font_size * 0.72))}px`,
                  }}
                >
                  {validActiveLine.source_text}
                </div>
              )}
              <div
                className="font-semibold tracking-wide subtitle-shadow mt-0.5 text-white line-clamp-2"
                style={{ fontSize: `${style.font_size}px` }}
              >
                {validActiveLine.translated_text ||
                  (validActiveLine.is_translating && (
                    <span className="text-white/60 text-sm font-normal">…</span>
                  ))}
              </div>
            </div>
          ) : initialHint || showControls ? (
            <div className="text-zinc-400 text-xs subtitle-shadow">
              实时字幕监听中（可按住拖动位置 · 悬停调节）
            </div>
          ) : null}
        </div>
      </div>
    </div>
  );
}
