import { useEffect, useRef, useState } from 'react';
import type { CSSProperties } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  AlertCircle,
  GripHorizontal,
  Languages,
  Lock,
  Minus,
  Plus,
  Square,
  Unlock,
} from 'lucide-react';
import type { AppSettings, OverlayStyleConfig, SubtitleLine } from '../shared/types';
import './overlay.css';

const OVERLAY_WIDTH = 780;
const IDLE_FADE_MS = 4000;
const FADE_DURATION_MS = 350;

/** 顶部悬停控制条(24) + 底部留白(8) + 窗口 1px 内边距×2 */
const OVERLAY_CHROME_H = 36;
const OVERLAY_MIN_H = 54;
const OVERLAY_MAX_H = 240;
/** 高度「快扩慢缩」高水位滞回时长：2 行变回 1 行后先稳住 3.5 秒，避免长短句交替时背景框反复跳动 */
const SHRINK_HOLD_MS = 3500;
/** 忽略 4px 以内的字体渲染微差 */
const HEIGHT_DEADBAND_PX = 4;

/** 5 根电平条的点亮阈值，越低越先亮 */
const METER_THRESHOLDS = [0.04, 0.09, 0.15, 0.24, 0.34];

const DEFAULT_STYLE: OverlayStyleConfig = {
  bilingual: true,
  font_size: 20,
  bg_opacity: 0.72,
  max_lines: 1,
  click_through: false,
  show_audio_meter: true,
};

/** 未测量到实际文本高度前的估算值（按一行原文 + 一行译文计算），须与 Rust 侧保持一致 */
function estimateOverlayHeight(fontSize: number, bilingual: boolean): number {
  const fs = Math.min(36, Math.max(14, fontSize));
  const content = bilingual ? fs * 0.72 * 1.35 + fs * 1.3 + 2 : fs * 1.3;
  return Math.round(Math.max(26, content) + OVERLAY_CHROME_H);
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
  return latin >= 12 && latin > cjk * 4;
}

export function OverlayApp() {
  const [activeLine, setActiveLine] = useState<SubtitleLine | null>(null);
  const [fadingOut, setFadingOut] = useState(false);
  const [initialHint, setInitialHint] = useState(true);
  const [style, setStyle] = useState<OverlayStyleConfig>(DEFAULT_STYLE);
  const [settingsLoaded, setSettingsLoaded] = useState(false);
  const [clickThrough, setClickThrough] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [hovered, setHovered] = useState(false);
  const [contentHeight, setContentHeight] = useState<number | null>(null);

  const settingsRef = useRef<AppSettings | null>(null);
  const styleRef = useRef<OverlayStyleConfig>(DEFAULT_STYLE);
  styleRef.current = style;
  const appliedHeightRef = useRef<number | null>(null);
  const shrinkTimerRef = useRef<number | null>(null);
  const pendingShrinkHeightRef = useRef<number | null>(null);
  const lastLayoutKeyRef = useRef<string>('');
  const textRef = useRef<HTMLDivElement | null>(null);
  const meterBarRefs = useRef<Array<HTMLElement | null>>([]);
  const idleTimerRef = useRef<number | null>(null);
  const clearTimerRef = useRef<number | null>(null);
  const latestDisplayedLineRef = useRef<SubtitleLine | null>(null);

  const cancelShrinkTimer = () => {
    if (shrinkTimerRef.current !== null) {
      window.clearTimeout(shrinkTimerRef.current);
      shrinkTimerRef.current = null;
    }
    pendingShrinkHeightRef.current = null;
  };

  const applyOverlayHeight = (rawTargetH: number) => {
    const targetH = Math.min(OVERLAY_MAX_H, Math.max(OVERLAY_MIN_H, Math.round(rawTargetH)));
    if (appliedHeightRef.current === targetH) return;
    appliedHeightRef.current = targetH;
    invoke('resize_overlay_anchor_bottom', {
      logicalWidth: OVERLAY_WIDTH,
      logicalHeight: targetH,
    }).catch(() => {});
  };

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
        // 在完全淡出不可见状态下静默复位回单行高度，下次开聊从紧凑高度起步
        cancelShrinkTimer();
        setContentHeight(null);
        const s = styleRef.current;
        applyOverlayHeight(estimateOverlayHeight(s.font_size, s.bilingual));
      }, FADE_DURATION_MS);
    }, delayMs);
  };

  // 初次打开时短暂展示“监听中…”定位提示，2.5 秒后自动隐去避免遮挡视频
  useEffect(() => {
    const t = window.setTimeout(() => setInitialHint(false), 2500);
    return () => window.clearTimeout(t);
  }, []);

  // 实时测量字幕实际占用高度：短句收紧、长句自动放宽，让浮窗始终贴合文字
  useEffect(() => {
    const el = textRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver((entries) => {
      const next = entries[0]?.contentRect.height ?? 0;
      if (next < 4) return; // 空闲清空时保持上一次高度，避免窗口抖动
      setContentHeight((prev) => (prev !== null && Math.abs(prev - next) < 0.5 ? prev : next));
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // 按实测内容高度原子同步窗口尺寸（底边锁死 + 3.5 秒快扩慢缩滞回，杜绝 1 行↔2 行频繁跳动）
  useEffect(() => {
    if (!settingsLoaded) return;
    const layoutKey = `${style.font_size}:${style.bilingual ? 1 : 0}`;
    const styleChanged = lastLayoutKeyRef.current !== layoutKey;
    lastLayoutKeyRef.current = layoutKey;

    const fallback = estimateOverlayHeight(style.font_size, style.bilingual) - OVERLAY_CHROME_H;
    const contentH = contentHeight !== null && contentHeight >= 4 ? contentHeight : fallback;
    const desiredH = Math.min(
      OVERLAY_MAX_H,
      Math.max(OVERLAY_MIN_H, Math.round(contentH + OVERLAY_CHROME_H)),
    );

    const currentH = appliedHeightRef.current;
    // 首次加载或用户主动改字号/切换双语时立刻贴合，不走回缩延迟
    if (currentH === null || styleChanged) {
      cancelShrinkTimer();
      applyOverlayHeight(desiredH);
      return;
    }

    // 变高（如 1 行 -> 2 行）：立即原子扩高，避免遮挡/裁切字幕
    if (desiredH > currentH + HEIGHT_DEADBAND_PX) {
      cancelShrinkTimer();
      applyOverlayHeight(desiredH);
      return;
    }

    // 在死区范围内（保持当前高水位）：取消任何待执行的回缩
    if (desiredH >= currentH - HEIGHT_DEADBAND_PX) {
      cancelShrinkTimer();
      return;
    }

    // 变矮（如 2 行 -> 1 行）：保持当前高度 3.5 秒，仅持续短句时才平滑收回
    pendingShrinkHeightRef.current = desiredH;
    if (shrinkTimerRef.current === null) {
      shrinkTimerRef.current = window.setTimeout(() => {
        shrinkTimerRef.current = null;
        const target = pendingShrinkHeightRef.current;
        pendingShrinkHeightRef.current = null;
        if (target !== null) {
          applyOverlayHeight(target);
        }
      }, SHRINK_HOLD_MS);
    }
  }, [settingsLoaded, style.font_size, style.bilingual, contentHeight]);

  useEffect(() => () => cancelShrinkTimer(), []);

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
      const level = Math.min(1, event.payload * 8);
      for (let idx = 0; idx < METER_THRESHOLDS.length; idx += 1) {
        const bar = meterBarRefs.current[idx];
        if (!bar) continue;
        const height = Math.max(16, Math.min(100, level * 100 * (0.85 + idx * 0.09)));
        bar.style.height = `${height}%`;
        bar.style.backgroundColor = level >= METER_THRESHOLDS[idx] ? '#f2f2ef' : '#52525b';
      }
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
        className={`ov-card ${cardOpacityClass} ${clickThrough ? 'is-through' : 'is-interactive'}`}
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
          </div>

          <div className="flex items-center gap-1 shrink-0">
            <button
              onClick={() => persistStyle({ bilingual: !style.bilingual })}
              className={`px-2 py-0.5 rounded-md flex items-center gap-1 transition cursor-pointer ${
                style.bilingual
                  ? 'bg-white/20 text-white'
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
              className="p-1 rounded-md hover:bg-white/10 text-zinc-300 cursor-pointer"
              title="锁定鼠标穿透 (Alt+L 解锁)"
            >
              {clickThrough ? <Lock className="w-3 h-3" /> : <Unlock className="w-3 h-3" />}
            </button>

            <button
              onClick={() => invoke('stop_subtitle')}
              className="p-1 rounded-md hover:bg-white/15 text-zinc-300 cursor-pointer"
              title="停止实时字幕 (Alt+4)"
            >
              <Square className="w-3 h-3 fill-current" />
            </button>
          </div>
        </div>

        {/* 主区域：左侧实时电平 + 居中两段字幕 + 右侧延迟读数 */}
        <div
          onMouseDown={handleStartDrag}
          className={`ov-body ${clickThrough ? '' : 'cursor-move'}`}
          style={{ '--ov-fs': `${style.font_size}px` } as CSSProperties}
        >
          {style.show_audio_meter && (
            <div className="ov-meter" title="系统音频捕获电平">
              {METER_THRESHOLDS.map((_, idx) => (
                <i
                  key={idx}
                  ref={(el) => {
                    meterBarRefs.current[idx] = el;
                  }}
                  style={{ height: '16%', backgroundColor: '#52525b' }}
                />
              ))}
            </div>
          )}

          <div className="ov-text">
            <div ref={textRef}>
              {errorMsg ? (
                <div className="flex items-center justify-center gap-2.5 text-sm text-white/95 subtitle-shadow">
                  <AlertCircle className="w-4 h-4 text-[#f87171] shrink-0" />
                  <span className="truncate">{errorMsg}</span>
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
                <div key={validActiveLine.segment_id} className="ov-line">
                  {settingsLoaded && style.bilingual && (
                    <div className="ov-source subtitle-shadow">{validActiveLine.source_text}</div>
                  )}
                  <div className="ov-translation subtitle-shadow">
                    {validActiveLine.translated_text ? (
                      validActiveLine.translated_text
                    ) : validActiveLine.is_translating ? (
                      <span className="text-white/55 font-normal">…</span>
                    ) : (
                      '\u00A0'
                    )}
                  </div>
                </div>
              ) : initialHint || showControls ? (
                <div className="text-zinc-400 text-xs subtitle-shadow">
                  实时字幕监听中（可按住拖动位置 · 悬停调节）
                </div>
              ) : null}
            </div>
          </div>

          {/* 右侧占位与左侧电平条对称，保证字幕文本始终居中 */}
          <div className="ov-meta">
            {validActiveLine && !errorMsg && (
              <>
                <span className="ov-dot" />
                {validActiveLine.latency_ms > 0 && (
                  <span className="ov-latency">{Math.round(validActiveLine.latency_ms)} ms</span>
                )}
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
