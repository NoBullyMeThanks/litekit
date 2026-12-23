import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit, listen } from '@tauri-apps/api/event';

/** 选区页脚本开始执行的时刻（用于把「页面启动」与「拉图解码」拆开计时） */
const pageLoadedAt = Date.now();
import {
  ArrowUpRight,
  Check,
  Circle,
  Download,
  Grid2x2,
  GripVertical,
  Maximize2,
  MousePointer2,
  Pencil,
  Pin,
  Redo2,
  ScanText,
  Square,
  StickyNote,
  Subtitles,
  Type,
  Undo2,
  Volume2,
  VolumeX,
  X,
} from 'lucide-react';
import type {
  AppSettings,
  CapturedScreenMeta,
  DetectedWindowRect,
  RecordingFormat,
} from '../shared/types';
import {
  annotationBounds,
  annotationHandles,
  clampBoundsToArea,
  findTopAnnotationStrokeAt,
  isInsideAnnotation,
  moveArrowEndpoint,
  nextAnnotationId,
  resizeBoundsByHandle,
  restyleAnnotation,
  scaleAnnotation,
  translateAnnotation,
  type Annotation,
  type HandleId,
  type Point,
  type Rect,
} from './annotation';

type DrawTool = 'select' | 'rect' | 'arrow' | 'pen' | 'mosaic' | 'text';

interface FloatingTip {
  label: string;
  shortcut?: string;
  cx: number;
  top: number;
  bottom: number;
}

const COLORS = ['#ef4444', '#f59e0b', '#22c55e', '#38bdf8', '#ffffff'];
const STROKE_WIDTHS = [2, 4, 7];

function normalizeRect(x1: number, y1: number, x2: number, y2: number): Rect {
  return {
    x: Math.min(x1, x2),
    y: Math.min(y1, y2),
    w: Math.abs(x2 - x1),
    h: Math.abs(y2 - y1),
  };
}

function clampRect(r: Rect, maxW: number, maxH: number): Rect {
  const x = Math.max(0, Math.min(r.x, maxW - 1));
  const y = Math.max(0, Math.min(r.y, maxH - 1));
  const w = Math.max(1, Math.min(r.w, maxW - x));
  const h = Math.max(1, Math.min(r.h, maxH - y));
  return { x, y, w, h };
}

function drawArrow(
  ctx: CanvasRenderingContext2D,
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  color: string,
  width: number,
) {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const len = Math.hypot(dx, dy);
  if (len < 2) return;

  const angle = Math.atan2(dy, dx);
  const headLen = Math.max(12, width * 4.2);
  const headAngle = Math.PI / 6.5;

  ctx.save();
  ctx.strokeStyle = color;
  ctx.fillStyle = color;
  ctx.lineWidth = width;
  ctx.lineCap = 'round';
  ctx.beginPath();
  ctx.moveTo(x1, y1);
  ctx.lineTo(x2 - Math.cos(angle) * (headLen * 0.72), y2 - Math.sin(angle) * (headLen * 0.72));
  ctx.stroke();

  ctx.beginPath();
  ctx.moveTo(x2, y2);
  ctx.lineTo(
    x2 - headLen * Math.cos(angle - headAngle),
    y2 - headLen * Math.sin(angle - headAngle),
  );
  ctx.lineTo(
    x2 - headLen * Math.cos(angle + headAngle),
    y2 - headLen * Math.sin(angle + headAngle),
  );
  ctx.closePath();
  ctx.fill();
  ctx.restore();
}

function drawMosaicStroke(
  ctx: CanvasRenderingContext2D,
  points: Point[],
  brushSize: number,
  sourceImageData: ImageData | null,
  scaleX: number,
  scaleY: number,
) {
  if (!sourceImageData || points.length === 0) return;
  const block = Math.max(8, Math.round(brushSize * 0.65));
  const drawn = new Set<number>();
  const { data, width: imgW, height: imgH } = sourceImageData;

  const stampCell = (cx: number, cy: number) => {
    const gx = Math.floor(cx / block) * block;
    const gy = Math.floor(cy / block) * block;
    const key = ((gx & 0xffff) << 16) | (gy & 0xffff);
    if (drawn.has(key)) return;
    drawn.add(key);

    const sx = Math.max(0, Math.min(imgW - 1, Math.round((gx + block * 0.5) * scaleX)));
    const sy = Math.max(0, Math.min(imgH - 1, Math.round((gy + block * 0.5) * scaleY)));
    const idx = (sy * imgW + sx) * 4;
    ctx.fillStyle = `rgb(${data[idx]}, ${data[idx + 1]}, ${data[idx + 2]})`;
    ctx.fillRect(gx, gy, block + 0.5, block + 0.5);
  };

  const radius = Math.max(block, brushSize);
  for (let i = 0; i < points.length; i++) {
    const p = points[i];
    const prev = i > 0 ? points[i - 1] : p;
    const dist = Math.hypot(p.x - prev.x, p.y - prev.y);
    const steps = Math.max(1, Math.ceil(dist / (block * 0.5)));
    for (let s = 0; s <= steps; s++) {
      const t = s / steps;
      const px = prev.x + (p.x - prev.x) * t;
      const py = prev.y + (p.y - prev.y) * t;
      for (let ox = -radius / 2; ox <= radius / 2; ox += block) {
        for (let oy = -radius / 2; oy <= radius / 2; oy += block) {
          stampCell(px + ox, py + oy);
        }
      }
    }
  }
}

function renderAnnotation(
  ctx: CanvasRenderingContext2D,
  ann: Annotation,
  sourceImageData: ImageData | null,
  scaleX: number,
  scaleY: number,
) {
  ctx.save();
  switch (ann.kind) {
    case 'rect': {
      ctx.strokeStyle = ann.color;
      ctx.lineWidth = ann.width;
      ctx.lineJoin = 'round';
      ctx.strokeRect(ann.x, ann.y, ann.w, ann.h);
      break;
    }
    case 'arrow': {
      drawArrow(ctx, ann.x1, ann.y1, ann.x2, ann.y2, ann.color, ann.width);
      break;
    }
    case 'pen': {
      if (ann.points.length < 2) break;
      ctx.strokeStyle = ann.color;
      ctx.lineWidth = ann.width;
      ctx.lineCap = 'round';
      ctx.lineJoin = 'round';
      ctx.beginPath();
      ctx.moveTo(ann.points[0].x, ann.points[0].y);
      for (let i = 1; i < ann.points.length; i++) {
        ctx.lineTo(ann.points[i].x, ann.points[i].y);
      }
      ctx.stroke();
      break;
    }
    case 'mosaic': {
      drawMosaicStroke(ctx, ann.points, ann.brushSize, sourceImageData, scaleX, scaleY);
      break;
    }
    case 'text': {
      if (!ann.text.trim()) break;
      ctx.font = `600 ${ann.fontSize}px "Segoe UI", "Microsoft YaHei UI", sans-serif`;
      ctx.textBaseline = 'top';
      ctx.lineWidth = 3;
      ctx.strokeStyle = 'rgba(0, 0, 0, 0.78)';
      ctx.strokeText(ann.text, ann.x, ann.y);
      ctx.fillStyle = ann.color;
      ctx.fillText(ann.text, ann.x, ann.y);
      break;
    }
  }
  ctx.restore();
}

export function SelectorApp() {
  const params = new URLSearchParams(window.location.search);
  const monitorIdx = Number(params.get('mid') ?? '0');
  const initialActive = params.get('active') === '1';
  const rawMode = params.get('mode');
  const selectorMode: 'screenshot' | 'record' = rawMode === 'record' ? 'record' : 'screenshot';
  // 触发时刻（epoch ms，由 Rust 侧透传），用于首帧耗时打点
  const triggerAt = Number(params.get('t') ?? '0');
  const enableWindowDetect = true;

  const bgCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const bitmapRef = useRef<ImageBitmap | null>(null);
  const sourceImageDataRef = useRef<ImageData | null>(null);
  const metaRef = useRef<CapturedScreenMeta | null>(null);

  const [ready, setReady] = useState(false);
  const [isActiveMonitor, setIsActiveMonitor] = useState(initialActive);
  const [otherHasSelection, setOtherHasSelection] = useState(false);
  const [selection, setSelection] = useState<Rect | null>(null);
  const [hoverWin, setHoverWin] = useState<DetectedWindowRect | null>(null);
  const hoverWinRef = useRef<DetectedWindowRect | null>(null);
  const [isCreating, setIsCreating] = useState(false);
  const [tool, setTool] = useState<DrawTool>('select');
  const [color, setColor] = useState(COLORS[0]);
  const [strokeWidth, setStrokeWidth] = useState(STROKE_WIDTHS[1]);
  const [floatingTip, setFloatingTip] = useState<FloatingTip | null>(null);
  const toolbarRef = useRef<HTMLDivElement | null>(null);
  const [customToolbarPos, setCustomToolbarPos] = useState<{ left: number; top: number } | null>(
    null,
  );
  const [isDraggingToolbar, setIsDraggingToolbar] = useState(false);

  const showTip = useCallback((el: HTMLElement, label: string, shortcut?: string) => {
    const rect = el.getBoundingClientRect();
    setFloatingTip({
      label,
      shortcut,
      cx: rect.left + rect.width / 2,
      top: rect.top,
      bottom: rect.bottom,
    });
  }, []);

  const hideTip = useCallback(() => {
    setFloatingTip(null);
  }, []);

  const tipBind = useCallback(
    (label: string, shortcut?: string) => ({
      onMouseEnter: (e: React.MouseEvent<HTMLElement>) => showTip(e.currentTarget, label, shortcut),
      onMouseLeave: hideTip,
      onMouseDown: hideTip,
    }),
    [showTip, hideTip],
  );

  useEffect(() => {
    if (!selection || isCreating) {
      setFloatingTip(null);
      setCustomToolbarPos(null);
      setIsDraggingToolbar(false);
    }
  }, [selection, isCreating]);
  const [annotations, setAnnotations] = useState<Annotation[]>([]);
  const [draftAnn, setDraftAnn] = useState<Annotation | null>(null);
  // 标注二次编辑：当前选中对象 + 悬停高亮对象 + 撤销/重做快照栈
  const [selectedAnnId, setSelectedAnnId] = useState<string | null>(null);
  const [hoverAnnId, setHoverAnnId] = useState<string | null>(null);
  const historyRef = useRef<Annotation[][]>([]);
  const futureRef = useRef<Annotation[][]>([]);
  const [historyLen, setHistoryLen] = useState(0);
  const [futureLen, setFutureLen] = useState(0);

  const pushHistory = useCallback(() => {
    historyRef.current.push([...annotations]);
    if (historyRef.current.length > 80) historyRef.current.shift();
    futureRef.current = [];
    setHistoryLen(historyRef.current.length);
    setFutureLen(0);
  }, [annotations]);

  const undoAnnotations = useCallback(() => {
    const previous = historyRef.current.pop();
    if (!previous) return;
    futureRef.current.push([...annotations]);
    setAnnotations(previous);
    setSelectedAnnId(null);
    setHistoryLen(historyRef.current.length);
    setFutureLen(futureRef.current.length);
  }, [annotations]);

  const redoAnnotations = useCallback(() => {
    const next = futureRef.current.pop();
    if (!next) return;
    historyRef.current.push([...annotations]);
    setAnnotations(next);
    setSelectedAnnId(null);
    setHistoryLen(historyRef.current.length);
    setFutureLen(futureRef.current.length);
  }, [annotations]);
  const [textInput, setTextInput] = useState<{ x: number; y: number; value: string } | null>(null);
  const [recFormat, setRecFormat] = useState<RecordingFormat>('mp4');
  const [recAudio, setRecAudio] = useState(true);
  const [busy, setBusy] = useState(false);
  const textInputRef = useRef<HTMLInputElement | null>(null);

  const dragModeRef = useRef<
    | { type: 'none' }
    | {
        type: 'create';
        startX: number;
        startY: number;
        hoverCandidate: DetectedWindowRect | null;
        hasDragged: boolean;
      }
    | { type: 'move'; startX: number; startY: number; orig: Rect }
    | { type: 'resize'; handle: HandleId; startX: number; startY: number; orig: Rect }
    | { type: 'draw'; startX: number; startY: number }
    // 以下三种为「已画好的标注」的二次编辑手势
    | { type: 'ann-move'; id: string; startX: number; startY: number; orig: Annotation; pushed: boolean }
    | {
        type: 'ann-scale';
        id: string;
        handle: HandleId;
        startX: number;
        startY: number;
        orig: Annotation;
        origBounds: Rect;
        pushed: boolean;
      }
    | { type: 'ann-point'; id: string; which: 'start' | 'end'; orig: Annotation; pushed: boolean }
    | {
        type: 'toolbar-move';
        startX: number;
        startY: number;
        origLeft: number;
        origTop: number;
        width: number;
        height: number;
      }
  >({ type: 'none' });

  const findHoverWindowAtPhys = useCallback(
    (px: number, py: number): DetectedWindowRect | null => {
      if (!enableWindowDetect) return null;
      const meta = metaRef.current;
      if (!meta || !meta.windows || meta.windows.length === 0) return null;
      const cx = Math.max(0, Math.min(meta.width - 1, px));
      const cy = Math.max(0, Math.min(meta.height - 1, py));
      for (const win of meta.windows) {
        if (cx >= win.x && cx < win.x + win.w && cy >= win.y && cy < win.y + win.h) {
          return win;
        }
      }
      return null;
    },
    [enableWindowDetect],
  );

  const findHoverWindowAtClient = useCallback(
    (clientX: number, clientY: number): DetectedWindowRect | null => {
      const bitmap = bitmapRef.current;
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      if (!bitmap || vw <= 0 || vh <= 0) return null;
      return findHoverWindowAtPhys(
        (clientX * bitmap.width) / vw,
        (clientY * bitmap.height) / vh,
      );
    },
    [findHoverWindowAtPhys],
  );

  const physWinToViewportRect = useCallback((win: DetectedWindowRect): Rect | null => {
    const bitmap = bitmapRef.current;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    if (!bitmap || vw <= 0 || vh <= 0) return null;
    const scaleX = bitmap.width / vw;
    const scaleY = bitmap.height / vh;
    return clampRect(
      {
        x: win.x / scaleX,
        y: win.y / scaleY,
        w: win.w / scaleX,
        h: win.h / scaleY,
      },
      vw,
      vh,
    );
  }, []);

  // 录屏模式下读取用户保存的默认格式与声音开关
  useEffect(() => {
    if (selectorMode !== 'record') return;
    invoke<AppSettings>('get_settings')
      .then((s) => {
        if (s?.recorder) {
          setRecFormat(s.recorder.default_format === 'gif' ? 'gif' : 'mp4');
          setRecAudio(Boolean(s.recorder.record_audio));
        }
      })
      .catch(() => {});
  }, [selectorMode]);

  // 加载本显示器对应的冻结原生 RGBA 帧，并同步多屏激活状态（仅鼠标当前所在屏变灰进入截屏态）
  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];

    listen<number>('selector:hover-monitor', (event) => {
      const nextActive = event.payload === monitorIdx;
      setIsActiveMonitor(nextActive);
      if (!nextActive) {
        hoverWinRef.current = null;
        setHoverWin(null);
      }
    }).then((fn) => unlisteners.push(fn));

    listen<{ monitorIdx: number; locked: boolean }>('selector:selection-lock', (event) => {
      if (event.payload.monitorIdx !== monitorIdx) {
        setOtherHasSelection(event.payload.locked);
        if (event.payload.locked) {
          setIsActiveMonitor(false);
          hoverWinRef.current = null;
          setHoverWin(null);
          setSelection(null);
          setAnnotations([]);
          setDraftAnn(null);
          setTextInput(null);
          setTool('select');
        }
      }
    }).then((fn) => unlisteners.push(fn));

    (async () => {
      const loadStarted = performance.now();
      try {
        const [meta, bytes] = await Promise.all([
          invoke<CapturedScreenMeta>('get_capture_meta', { monitorIdx }),
          invoke<ArrayBuffer>('get_capture_image', { monitorIdx }),
        ]);
        if (!active) return;
        metaRef.current = meta;
        setIsActiveMonitor(meta.is_cursor_monitor);

        // 直接零拷贝封装原生 RGBA8 为 ImageData（同时复用给马赛克采样），零 PNG 解码与 GPU 回读开销
        const imageData = new ImageData(new Uint8ClampedArray(bytes), meta.width, meta.height);
        sourceImageDataRef.current = imageData;
        const bitmap = await createImageBitmap(imageData);
        if (!active) {
          bitmap.close();
          return;
        }
        bitmapRef.current = bitmap;

        // 打开截图瞬间若鼠标已位于某个软件窗口上，立即高亮该窗口作为待选区
        if (
          meta.is_cursor_monitor &&
          meta.initial_cursor_x !== null &&
          meta.initial_cursor_y !== null
        ) {
          const initialHit = findHoverWindowAtPhys(meta.initial_cursor_x, meta.initial_cursor_y);
          hoverWinRef.current = initialHit;
          setHoverWin(initialHit);
        }

        setReady(true);
        if (triggerAt > 0) {
          void invoke('report_selector_ready', {
            monitorIdx,
            sinceTriggerMs: Math.max(0, Date.now() - triggerAt),
            pageMs: Math.max(0, pageLoadedAt - triggerAt),
            bitmapMs: Math.round(performance.now() - loadStarted),
          }).catch(() => {});
        }
      } catch {
        invoke('cancel_screenshot').catch(() => {});
      }
    })();

    return () => {
      active = false;
      unlisteners.forEach((fn) => fn());
      bitmapRef.current?.close();
    };
  }, [monitorIdx, findHoverWindowAtPhys]);

  // 底层静态冻结画面仅绘制一次（及窗口 resize 时），避免每帧重复绘制两遍 4K 全屏 bitmap
  const drawBackground = useCallback(() => {
    const bg = bgCanvasRef.current;
    const bitmap = bitmapRef.current;
    if (!bg || !bitmap) return;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const dpr = window.devicePixelRatio || 1;
    const tw = Math.round(vw * dpr);
    const th = Math.round(vh * dpr);
    if (bg.width !== tw || bg.height !== th) {
      bg.width = tw;
      bg.height = th;
    }
    const ctx = bg.getContext('2d', { alpha: false });
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.drawImage(bitmap, 0, 0, vw, vh);
  }, []);

  // 顶层交互画布：用 4 块暗色遮罩环绕挖空选区 + 绘制标注，完全省去每帧 2 次 4K 全屏 drawImage
  const redraw = useCallback(() => {
    const canvas = canvasRef.current;
    const bitmap = bitmapRef.current;
    if (!canvas || !bitmap) return;

    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const dpr = window.devicePixelRatio || 1;
    const tw = Math.round(vw * dpr);
    const th = Math.round(vh * dpr);
    if (canvas.width !== tw || canvas.height !== th) {
      canvas.width = tw;
      canvas.height = th;
    }

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const scaleX = bitmap.width / vw;
    const scaleY = bitmap.height / vh;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, vw, vh);

    const drawDimAround = (rx: number, ry: number, rw: number, rh: number) => {
      ctx.fillStyle = 'rgba(0, 0, 0, 0.42)';
      if (ry > 0) ctx.fillRect(0, 0, vw, ry);
      const bottom = ry + rh;
      if (bottom < vh) ctx.fillRect(0, bottom, vw, vh - bottom);
      if (rx > 0) ctx.fillRect(0, ry, rx, rh);
      const right = rx + rw;
      if (right < vw) ctx.fillRect(right, ry, vw - right, rh);
    };

    if (selection && selection.w >= 2 && selection.h >= 2) {
      const { x, y, w, h } = selection;
      drawDimAround(x, y, w, h);

      if (annotations.length > 0 || draftAnn) {
        ctx.save();
        ctx.beginPath();
        ctx.rect(x, y, w, h);
        ctx.clip();
        for (const ann of annotations) {
          renderAnnotation(ctx, ann, sourceImageDataRef.current, scaleX, scaleY);
        }
        if (draftAnn) {
          renderAnnotation(ctx, draftAnn, sourceImageDataRef.current, scaleX, scaleY);
        }
        ctx.restore();
      }

      ctx.strokeStyle = '#ffffff';
      ctx.lineWidth = 1.5;
      ctx.strokeRect(x + 0.5, y + 0.5, w - 1, h - 1);
    } else if (!selection && isActiveMonitor && !otherHasSelection && hoverWin) {
      const hx = Math.max(0, Math.min(hoverWin.x / scaleX, vw - 1));
      const hy = Math.max(0, Math.min(hoverWin.y / scaleY, vh - 1));
      const hw = Math.max(1, Math.min(hoverWin.w / scaleX, vw - hx));
      const hh = Math.max(1, Math.min(hoverWin.h / scaleY, vh - hy));

      drawDimAround(hx, hy, hw, hh);

      ctx.save();
      ctx.strokeStyle = 'rgba(255,255,255,0.9)';
      ctx.lineWidth = 2;
      ctx.strokeRect(hx + 1, hy + 1, Math.max(0, hw - 2), Math.max(0, hh - 2));
      ctx.restore();
    } else if (isActiveMonitor) {
      ctx.fillStyle = 'rgba(0, 0, 0, 0.42)';
      ctx.fillRect(0, 0, vw, vh);
    }
  }, [isActiveMonitor, otherHasSelection, selection, hoverWin, annotations, draftAnn]);

  useEffect(() => {
    if (ready) drawBackground();
  }, [ready, drawBackground]);

  useEffect(() => {
    if (ready) redraw();
  }, [ready, redraw]);

  // 监听窗口物理尺寸调整后立即重绘，避免高分屏瞬时拉伸
  useEffect(() => {
    if (!ready) return;
    const onResize = () => {
      drawBackground();
      redraw();
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [ready, drawBackground, redraw]);

  // 文本输入框挂载后下一帧强制聚焦，防止被画布抢走焦点
  useEffect(() => {
    if (!textInput) return;
    const raf = window.requestAnimationFrame(() => {
      textInputRef.current?.focus();
    });
    return () => window.cancelAnimationFrame(raf);
  }, [textInput?.x, textInput?.y]);

  const buildPendingTextAnnotation = useCallback((): Annotation | null => {
    if (!textInput) return null;
    const val = textInput.value.trim();
    if (!val) return null;
    return {
      id: nextAnnotationId(),
      kind: 'text',
      x: textInput.x,
      y: textInput.y,
      text: val,
      color,
      fontSize: Math.max(16, strokeWidth * 4 + 10),
    };
  }, [textInput, color, strokeWidth]);

  const commitTextInput = useCallback(() => {
    const ann = buildPendingTextAnnotation();
    if (ann) {
      pushHistory();
      setAnnotations((prev) => [...prev, ann]);
      setSelectedAnnId(ann.id);
    }
    setTextInput(null);
  }, [buildPendingTextAnnotation, pushHistory]);

  const getSelectedImage = useCallback(() => {
    const bitmap = bitmapRef.current;
    if (!bitmap || !selection || selection.w < 2 || selection.h < 2) return null;

    const scaleX = bitmap.width / window.innerWidth;
    const scaleY = bitmap.height / window.innerHeight;
    const crop = {
      x: Math.round(selection.x * scaleX),
      y: Math.round(selection.y * scaleY),
      w: Math.max(1, Math.round(selection.w * scaleX)),
      h: Math.max(1, Math.round(selection.h * scaleY)),
    };
    return { bitmap, scaleX, scaleY, crop };
  }, [selection]);

  const getRegionOptions = useCallback(() => {
    const selected = getSelectedImage();
    const meta = metaRef.current;
    if (!selected || !meta) return null;
    const { crop } = selected;
    return {
      headers: {
        'x-litekit-screenshot-region': JSON.stringify({
          x: meta.monitor_x + crop.x,
          y: meta.monitor_y + crop.y,
          w: crop.w,
          h: crop.h,
        }),
      },
    };
  }, [getSelectedImage]);

  // 合成物理分辨率裁剪 PNG，包含尚未回车提交的文字。二进制缓冲直接传给 Rust。
  const exportCroppedPng = useCallback(async (): Promise<ArrayBuffer | null> => {
    const selected = getSelectedImage();
    if (!selected || !selection) return null;
    const { bitmap, scaleX, scaleY, crop } = selected;

    const out = document.createElement('canvas');
    out.width = crop.w;
    out.height = crop.h;
    const ctx = out.getContext('2d');
    if (!ctx) return null;

    const pendingText = buildPendingTextAnnotation();
    const allAnnotations = pendingText ? [...annotations, pendingText] : annotations;

    ctx.drawImage(bitmap, crop.x, crop.y, crop.w, crop.h, 0, 0, crop.w, crop.h);
    ctx.save();
    ctx.scale(scaleX, scaleY);
    ctx.translate(-selection.x, -selection.y);
    for (const ann of allAnnotations) {
      renderAnnotation(ctx, ann, sourceImageDataRef.current, scaleX, scaleY);
    }
    ctx.restore();

    const blob = await new Promise<Blob | null>((resolve) => out.toBlob(resolve, 'image/png'));
    return blob?.arrayBuffer() ?? null;
  }, [selection, annotations, buildPendingTextAnnotation, getSelectedImage]);

  const handleCopy = useCallback(async () => {
    if (busy || !selection) return;
    commitTextInput();
    setBusy(true);
    try {
      if (annotations.length === 0 && !buildPendingTextAnnotation()) {
        const selected = getSelectedImage();
        if (selected) await invoke('copy_screenshot_pixels', { crop: selected.crop });
      } else {
        const bytes = await exportCroppedPng();
        if (bytes) await invoke('copy_screenshot', bytes);
      }
    } catch (error) {
      void invoke('show_toast', { kind: 'err', message: String(error) }).catch(() => {});
    } finally {
      setBusy(false);
    }
  }, [
    busy,
    selection,
    annotations.length,
    buildPendingTextAnnotation,
    commitTextInput,
    getSelectedImage,
    exportCroppedPng,
  ]);

  const handleSave = useCallback(async () => {
    if (busy || !selection) return;
    commitTextInput();
    setBusy(true);
    try {
      const bytes = await exportCroppedPng();
      if (bytes) {
        await invoke('save_screenshot', bytes);
      }
    } catch (error) {
      void invoke('show_toast', { kind: 'err', message: String(error) }).catch(() => {});
    } finally {
      setBusy(false);
    }
  }, [busy, selection, commitTextInput, exportCroppedPng]);

  const handlePin = useCallback(async () => {
    if (busy) return;
    const region = getRegionOptions();
    if (!region) return;
    commitTextInput();
    setBusy(true);
    try {
      const bytes = await exportCroppedPng();
      if (bytes) {
        await invoke('pin_screenshot', bytes, region);
      }
    } finally {
      setBusy(false);
    }
  }, [busy, getRegionOptions, commitTextInput, exportCroppedPng]);

  const handleAddToNote = useCallback(async () => {
    if (busy || !selection) return;
    commitTextInput();
    setBusy(true);
    try {
      const png = await exportCroppedPng();
      if (png) await invoke('note_from_screenshot', png);
    } catch (error) {
      void invoke('show_toast', { kind: 'err', message: String(error) }).catch(() => {});
    } finally {
      setBusy(false);
    }
  }, [busy, selection, commitTextInput, exportCroppedPng]);

  const handleOcrRecognize = useCallback(async () => {
    if (busy) return;
    const region = getRegionOptions();
    if (!region) return;
    commitTextInput();
    setBusy(true);
    try {
      const bytes = await exportCroppedPng();
      if (bytes) {
        await invoke('ocr_recognize_region', bytes, region);
      }
    } catch {
      // 后端已弹窗提示缺失模型或异常
    } finally {
      setBusy(false);
    }
  }, [busy, getRegionOptions, commitTextInput, exportCroppedPng]);

  const handleOcrTrack = useCallback(async () => {
    if (busy || !selection || !metaRef.current || !bitmapRef.current) return;
    setBusy(true);
    try {
      const scaleX = bitmapRef.current.width / window.innerWidth;
      const scaleY = bitmapRef.current.height / window.innerHeight;
      await invoke('start_ocr_tracking', {
        physX: metaRef.current.monitor_x + Math.round(selection.x * scaleX),
        physY: metaRef.current.monitor_y + Math.round(selection.y * scaleY),
        physW: Math.max(16, Math.round(selection.w * scaleX)),
        physH: Math.max(16, Math.round(selection.h * scaleY)),
      });
    } catch {
      // 后端已弹窗提示缺失模型或异常
    } finally {
      setBusy(false);
    }
  }, [busy, selection]);

  const handleStartRecord = useCallback(async () => {
    if (busy || !selection || !metaRef.current || !bitmapRef.current) return;
    setBusy(true);
    try {
      const scaleX = bitmapRef.current.width / window.innerWidth;
      const scaleY = bitmapRef.current.height / window.innerHeight;
      await invoke('start_screen_recording', {
        physX: metaRef.current.monitor_x + Math.round(selection.x * scaleX),
        physY: metaRef.current.monitor_y + Math.round(selection.y * scaleY),
        physW: Math.max(64, Math.round(selection.w * scaleX)),
        physH: Math.max(64, Math.round(selection.h * scaleY)),
        format: recFormat,
        recordAudio: recFormat === 'mp4' ? recAudio : false,
      });
    } finally {
      setBusy(false);
    }
  }, [busy, selection, recFormat, recAudio]);

  // 键盘快捷键：Esc 取消、Enter 确认（复制截图 / 开始录屏）、T 识字翻译、P 贴图、Ctrl+C/S/Z
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (textInput) {
        if (e.key === 'Escape') {
          setTextInput(null);
        }
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        if (selectedAnnId) {
          setSelectedAnnId(null);
        } else {
          invoke('cancel_screenshot').catch(() => {});
        }
      } else if ((e.key === 'Delete' || e.key === 'Backspace') && selectedAnnId) {
        e.preventDefault();
        pushHistory();
        setAnnotations((prev) => prev.filter((a) => a.id !== selectedAnnId));
        setSelectedAnnId(null);
      } else if (e.key === 'Enter' && selection) {
        e.preventDefault();
        if (selectorMode === 'record') {
          handleStartRecord();
        } else {
          handleCopy();
        }
      } else if (
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey &&
        selection &&
        selectorMode === 'screenshot' &&
        e.key.toLowerCase() === 't'
      ) {
        e.preventDefault();
        handleOcrRecognize();
      } else if (
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey &&
        selection &&
        selectorMode === 'screenshot' &&
        e.key.toLowerCase() === 'p'
      ) {
        e.preventDefault();
        handlePin();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'z' && !e.shiftKey) {
        e.preventDefault();
        undoAnnotations();
      } else if (
        (e.ctrlKey || e.metaKey) &&
        (e.key.toLowerCase() === 'y' || (e.key.toLowerCase() === 'z' && e.shiftKey))
      ) {
        e.preventDefault();
        redoAnnotations();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'c' && selection) {
        e.preventDefault();
        handleCopy();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's' && selection) {
        e.preventDefault();
        handleSave();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [
    textInput,
    selection,
    selectorMode,
    selectedAnnId,
    pushHistory,
    undoAnnotations,
    redoAnnotations,
    handleCopy,
    handlePin,
    handleSave,
    handleOcrRecognize,
    handleStartRecord,
  ]);

  const onCanvasMouseDown = (e: React.MouseEvent<HTMLCanvasElement>) => {
    if (e.button === 2) return; // 右键在 contextMenu 里处理
    if (textInput) {
      commitTextInput();
      return;
    }

    const x = e.clientX;
    const y = e.clientY;

    // 未选区 -> 若悬停在软件窗口上先暂存候选（单击即选定该窗口，拖动超过 5px 则无感切换为自由拉框）
    if (!selection) {
      const candidate = enableWindowDetect
        ? hoverWinRef.current ?? findHoverWindowAtClient(x, y)
        : null;
      setIsActiveMonitor(true);
      if (candidate) {
        dragModeRef.current = {
          type: 'create',
          startX: x,
          startY: y,
          hoverCandidate: candidate,
          hasDragged: false,
        };
      } else {
        dragModeRef.current = {
          type: 'create',
          startX: x,
          startY: y,
          hoverCandidate: null,
          hasDragged: true,
        };
        setIsCreating(true);
        setSelection({ x, y, w: 1, h: 1 });
        emit('selector:selection-lock', { monitorIdx, locked: true }).catch(() => {});
      }
      return;
    }

    const inside =
      x >= selection.x &&
      x <= selection.x + selection.w &&
      y >= selection.y &&
      y <= selection.y + selection.h;

    if (!inside) return;

    // 任意工具下都先命中已有标注：按住线条即可直接拖动，不必先切换成选择工具
    const hitAnn = pickAnnotationAt(x, y);
    if (hitAnn) {
      setSelectedAnnId(hitAnn.id);
      dragModeRef.current = {
        type: 'ann-move',
        id: hitAnn.id,
        startX: x,
        startY: y,
        orig: hitAnn,
        pushed: false,
      };
      return;
    }

    if (tool === 'select') {
      setSelectedAnnId(null);
      dragModeRef.current = { type: 'move', startX: x, startY: y, orig: { ...selection } };
      return;
    }

    if (tool === 'text') {
      e.preventDefault();
      e.stopPropagation();
      setTextInput({ x, y, value: '' });
      return;
    }

    dragModeRef.current = { type: 'draw', startX: x, startY: y };
    setSelectedAnnId(null);
    if (tool === 'rect') {
      setDraftAnn({ id: nextAnnotationId(), kind: 'rect', x, y, w: 0, h: 0, color, width: strokeWidth });
    } else if (tool === 'arrow') {
      setDraftAnn({ id: nextAnnotationId(), kind: 'arrow', x1: x, y1: y, x2: x, y2: y, color, width: strokeWidth });
    } else if (tool === 'pen') {
      setDraftAnn({ id: nextAnnotationId(), kind: 'pen', points: [{ x, y }], color, width: strokeWidth });
    } else if (tool === 'mosaic') {
      setDraftAnn({ id: nextAnnotationId(), kind: 'mosaic', points: [{ x, y }], brushSize: strokeWidth * 5 + 8 });
    }
  };

  const onWindowMouseMove = (e: React.MouseEvent<HTMLDivElement>) => {
    const mode = dragModeRef.current;
    const x = e.clientX;
    const y = e.clientY;

    if (mode.type === 'none') {
      if (!selection && !otherHasSelection && enableWindowDetect) {
        const hit = findHoverWindowAtClient(x, y);
        if (hit !== hoverWinRef.current) {
          hoverWinRef.current = hit;
          setHoverWin(hit);
        }
      }
      // 实时命中高亮：任意工具下，鼠标移到线条上就提示「这里可以直接拖」
      if (selection) {
        const hovered = pickAnnotationAt(x, y);
        const nextHover = hovered ? hovered.id : null;
        setHoverAnnId((cur) => (cur === nextHover ? cur : nextHover));
      } else {
        setHoverAnnId((cur) => (cur === null ? cur : null));
      }
      return;
    }

    const vw = window.innerWidth;
    const vh = window.innerHeight;

    if (mode.type === 'create') {
      if (!mode.hasDragged) {
        if (Math.hypot(x - mode.startX, y - mode.startY) < 5) {
          return;
        }
        mode.hasDragged = true;
        hoverWinRef.current = null;
        setHoverWin(null);
        setIsCreating(true);
        emit('selector:selection-lock', { monitorIdx, locked: true }).catch(() => {});
      }
      setSelection(clampRect(normalizeRect(mode.startX, mode.startY, x, y), vw, vh));
    } else if (mode.type === 'move') {
      const dx = x - mode.startX;
      const dy = y - mode.startY;
      const nx = Math.max(0, Math.min(vw - mode.orig.w, mode.orig.x + dx));
      const ny = Math.max(0, Math.min(vh - mode.orig.h, mode.orig.y + dy));
      setSelection({ ...mode.orig, x: nx, y: ny });
    } else if (mode.type === 'resize') {
      const { orig, handle } = mode;
      let left = orig.x;
      let top = orig.y;
      let right = orig.x + orig.w;
      let bottom = orig.y + orig.h;
      const dx = x - mode.startX;
      const dy = y - mode.startY;

      if (handle.includes('w')) left += dx;
      if (handle.includes('e')) right += dx;
      if (handle.includes('n')) top += dy;
      if (handle.includes('s')) bottom += dy;

      setSelection(clampRect(normalizeRect(left, top, right, bottom), vw, vh));
    } else if (mode.type === 'ann-move') {
      if (!selection) return;
      if (!mode.pushed) {
        pushHistory();
        mode.pushed = true;
      }
      const origBounds = annotationBounds(mode.orig);
      const target = clampBoundsToArea(
        {
          x: origBounds.x + (x - mode.startX),
          y: origBounds.y + (y - mode.startY),
          w: origBounds.w,
          h: origBounds.h,
        },
        selection,
      );
      const dx = target.x - origBounds.x;
      const dy = target.y - origBounds.y;
      setAnnotations((prev) =>
        prev.map((a) => (a.id === mode.id ? translateAnnotation(mode.orig, dx, dy) : a)),
      );
    } else if (mode.type === 'ann-scale') {
      if (!selection) return;
      if (!mode.pushed) {
        pushHistory();
        mode.pushed = true;
      }
      const target = clampBoundsToArea(
        resizeBoundsByHandle(mode.origBounds, mode.handle, x - mode.startX, y - mode.startY),
        selection,
      );
      setAnnotations((prev) =>
        prev.map((a) =>
          a.id === mode.id ? scaleAnnotation(mode.orig, mode.origBounds, target) : a,
        ),
      );
    } else if (mode.type === 'ann-point') {
      if (!mode.pushed) {
        pushHistory();
        mode.pushed = true;
      }
      const arrow = mode.orig as Extract<Annotation, { kind: 'arrow' }>;
      setAnnotations((prev) =>
        prev.map((a) =>
          a.id === mode.id ? moveArrowEndpoint(arrow, mode.which, x, y) : a,
        ),
      );
    } else if (mode.type === 'toolbar-move') {
      const nx = Math.max(8, Math.min(vw - mode.width - 8, mode.origLeft + (x - mode.startX)));
      const ny = Math.max(8, Math.min(vh - mode.height - 8, mode.origTop + (y - mode.startY)));
      setCustomToolbarPos({ left: nx, top: ny });
    } else if (mode.type === 'draw') {
      setDraftAnn((prev) => {
        if (!prev) return null;
        if (prev.kind === 'rect') {
          const r = normalizeRect(mode.startX, mode.startY, x, y);
          return { ...prev, x: r.x, y: r.y, w: r.w, h: r.h };
        }
        if (prev.kind === 'arrow') {
          return { ...prev, x2: x, y2: y };
        }
        if (prev.kind === 'pen' || prev.kind === 'mosaic') {
          return { ...prev, points: [...prev.points, { x, y }] };
        }
        return prev;
      });
    }
  };

  const onWindowMouseUp = () => {
    const mode = dragModeRef.current;
    dragModeRef.current = { type: 'none' };

    if (mode.type === 'toolbar-move') {
      setIsDraggingToolbar(false);
      return;
    }

    if (mode.type === 'create') {
      setIsCreating(false);
      if (!mode.hasDragged) {
        if (mode.hoverCandidate) {
          const snapped = physWinToViewportRect(mode.hoverCandidate);
          if (snapped && snapped.w >= 6 && snapped.h >= 6) {
            hoverWinRef.current = null;
            setHoverWin(null);
            setSelection(snapped);
            emit('selector:selection-lock', { monitorIdx, locked: true }).catch(() => {});
            return;
          }
        }
        return;
      }
      setSelection((prev) => {
        if (prev && prev.w >= 6 && prev.h >= 6) {
          return { ...prev };
        }
        emit('selector:selection-lock', { monitorIdx, locked: false }).catch(() => {});
        return null;
      });
    } else if (mode.type === 'draw' && draftAnn) {
      const valid =
        draftAnn.kind === 'rect'
          ? draftAnn.w >= 3 || draftAnn.h >= 3
          : draftAnn.kind === 'arrow'
            ? Math.hypot(draftAnn.x2 - draftAnn.x1, draftAnn.y2 - draftAnn.y1) >= 4
            : draftAnn.kind === 'pen' || draftAnn.kind === 'mosaic'
              ? draftAnn.points.length >= 2
              : true;
      if (valid) {
        pushHistory();
        setAnnotations((prev) => [...prev, draftAnn]);
        // 画完立即选中：控制点直接出现，可马上拖动/缩放，无需切换工具
        setSelectedAnnId(draftAnn.id);
      }
      setDraftAnn(null);
    }
  };

  const onContextMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    if (textInput) {
      setTextInput(null);
      return;
    }
    if (selection) {
      setSelection(null);
      setAnnotations([]);
      setTool('select');
      emit('selector:selection-lock', { monitorIdx, locked: false }).catch(() => {});
      if (enableWindowDetect) {
        const hit = findHoverWindowAtClient(e.clientX, e.clientY);
        hoverWinRef.current = hit;
        setHoverWin(hit);
      }
    } else {
      invoke('cancel_screenshot').catch(() => {});
    }
  };

  const startResizeHandle = (handle: HandleId) => (e: React.MouseEvent) => {
    if (!selection || e.button !== 0) return;
    e.stopPropagation();
    dragModeRef.current = {
      type: 'resize',
      handle,
      startX: e.clientX,
      startY: e.clientY,
      orig: { ...selection },
    };
  };

  // 标注控制点：矩形/画笔/马赛克/文字按外框缩放，箭头两端各拖一个端点
  const startAnnotationHandle = (ann: Annotation, handle: HandleId) => (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    e.preventDefault();
    if (ann.kind === 'arrow') {
      dragModeRef.current = {
        type: 'ann-point',
        id: ann.id,
        which: handle === 'nw' ? 'start' : 'end',
        orig: ann,
        pushed: false,
      };
      return;
    }
    dragModeRef.current = {
      type: 'ann-scale',
      id: ann.id,
      handle,
      startX: e.clientX,
      startY: e.clientY,
      orig: ann,
      origBounds: annotationBounds(ann),
      pushed: false,
    };
  };

  // 选中标注后点颜色/粗细 = 直接修改该对象；未选中时只更新后续新标注的默认样式
  const applyStyleToSelection = useCallback(
    (nextColor: string, nextWidth: number) => {
      if (!selectedAnnId) return;
      pushHistory();
      setAnnotations((prev) =>
        prev.map((a) => (a.id === selectedAnnId ? restyleAnnotation(a, nextColor, nextWidth) : a)),
      );
    },
    [selectedAnnId, pushHistory],
  );

  // 切到绘制工具或撤掉选区时，清空标注选中态，避免残留控制点
  useEffect(() => {
    if (!selection) setSelectedAnnId(null);
  }, [tool, selection]);

  /**
   * 命中已有标注：线条命中优先（任意工具下都成立），
   * 已选中的对象额外允许从内部整块拖动，方便连续微调。
   */
  const pickAnnotationAt = useCallback(
    (x: number, y: number): Annotation | null => {
      if (!selection) return null;
      const selected = selectedAnnId
        ? annotations.find((a) => a.id === selectedAnnId)
        : undefined;
      if (selected && isInsideAnnotation(selected, x, y)) return selected;
      return findTopAnnotationStrokeAt(annotations, x, y);
    },
    [annotations, selectedAnnId, selection],
  );

  // 计算工具栏锚点位置：若用户手动拖动过则优先使用拖动位置（并约束在视口内），
  // 否则自动停靠在选区正下方，空间不足翻到上方，全屏时贴选区右下内侧
  const toolbarPos = (() => {
    if (!selection || isCreating) return null;
    const tbW =
      selectorMode === 'record'
        ? recFormat === 'mp4'
          ? 348
          : 278
        : tool !== 'select' || selectedAnnId
          ? 726
          : 594;
    const tbH = 44;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    if (customToolbarPos) {
      const actualW = toolbarRef.current?.offsetWidth || tbW;
      const actualH = toolbarRef.current?.offsetHeight || tbH;
      return {
        left: Math.max(8, Math.min(vw - actualW - 8, customToolbarPos.left)),
        top: Math.max(8, Math.min(vh - actualH - 8, customToolbarPos.top)),
      };
    }
    let left = selection.x + selection.w - tbW;
    left = Math.max(10, Math.min(vw - tbW - 10, left));
    let top = selection.y + selection.h + 10;
    if (top + tbH > vh - 10) {
      top = selection.y - tbH - 10;
    }
    if (top < 10) {
      top = selection.y + selection.h - tbH - 12;
    }
    return { left, top };
  })();

  const onToolbarMouseDown = (e: React.MouseEvent<HTMLDivElement>) => {
    e.stopPropagation();
    if (e.button !== 0) return;
    if ((e.target as HTMLElement).closest('button')) return;
    if (!toolbarPos) return;
    hideTip();
    const rect = toolbarRef.current?.getBoundingClientRect();
    dragModeRef.current = {
      type: 'toolbar-move',
      startX: e.clientX,
      startY: e.clientY,
      origLeft: rect ? rect.left : toolbarPos.left,
      origTop: rect ? rect.top : toolbarPos.top,
      width: rect ? rect.width : 594,
      height: rect ? rect.height : 44,
    };
    setIsDraggingToolbar(true);
  };

  const physW = selection && bitmapRef.current
    ? Math.round((selection.w * bitmapRef.current.width) / window.innerWidth)
    : 0;
  const physH = selection && bitmapRef.current
    ? Math.round((selection.h * bitmapRef.current.height) / window.innerHeight)
    : 0;

  const activateThisMonitorOnHover = () => {
    if (otherHasSelection || textInput) return;
    if (!isActiveMonitor) {
      setIsActiveMonitor(true);
      emit('selector:hover-monitor', monitorIdx).catch(() => {});
      invoke('focus_selector_window').catch(() => {});
    }
  };

  const hoverViewportRect =
    !selection && isActiveMonitor && !otherHasSelection && hoverWin
      ? physWinToViewportRect(hoverWin)
      : null;

  return (
    <div
      className="relative w-full h-full overflow-hidden"
      onMouseEnter={activateThisMonitorOnHover}
      onMouseLeave={() => {
        if (!selection && dragModeRef.current.type === 'none') {
          hoverWinRef.current = null;
          setHoverWin(null);
        }
      }}
      onMouseMove={(e) => {
        if (!isActiveMonitor && !otherHasSelection && dragModeRef.current.type === 'none') {
          activateThisMonitorOnHover();
        }
        onWindowMouseMove(e);
      }}
      onMouseUp={onWindowMouseUp}
      onContextMenu={onContextMenu}
    >
      <canvas
        ref={bgCanvasRef}
        className="fixed inset-0 block w-full h-full pointer-events-none"
      />
      <canvas
        ref={canvasRef}
        onMouseDown={onCanvasMouseDown}
        onDoubleClick={() => {
          if (selection && tool === 'select') {
            if (selectorMode === 'record') {
              handleStartRecord();
            } else {
              handleCopy();
            }
          }
        }}
        className={`relative z-10 block w-full h-full ${
          hoverAnnId || (selection && tool === 'select') ? 'cursor-move' : 'cursor-crosshair'
        }`}
      />

      {/* 悬停自动识别软件窗口时的尺寸与快捷提示角标 */}
      {hoverViewportRect && hoverWin && (
        <div
          className="fixed z-20 pointer-events-none px-2 py-0.5 rounded bg-zinc-950/88 border border-white/20 text-[11px] font-mono tabular-nums text-zinc-100 flex items-center gap-1.5 shadow-lg"
          style={{
            left: Math.max(8, Math.min(window.innerWidth - 220, hoverViewportRect.x)),
            top:
              hoverViewportRect.y >= 28 ? hoverViewportRect.y - 26 : hoverViewportRect.y + 8,
          }}
        >
          <span>
            {hoverWin.w} × {hoverWin.h}
          </span>
          <span className="text-white/60 font-sans text-[10px]">单击选定 · 拖动自选</span>
        </div>
      )}

      {/* 选区像素尺寸角标 */}
      {selection && selection.w >= 6 && selection.h >= 6 && (
        <div
          className="fixed z-20 pointer-events-none px-2 py-0.5 rounded bg-zinc-950/85 border border-white/15 text-[11px] font-mono tabular-nums text-zinc-200"
          style={{
            left: Math.max(8, selection.x),
            top: selection.y >= 28 ? selection.y - 24 : selection.y + 6,
          }}
        >
          {physW} × {physH}
        </div>
      )}

      {/* 8 个选区微调锚点（仅在非绘制模式且非拖拉中展示） */}
      {selection && tool === 'select' && !isCreating && (
        <>
          {(
            [
              ['nw', selection.x, selection.y, 'cursor-nwse-resize'],
              ['n', selection.x + selection.w / 2, selection.y, 'cursor-ns-resize'],
              ['ne', selection.x + selection.w, selection.y, 'cursor-nesw-resize'],
              ['e', selection.x + selection.w, selection.y + selection.h / 2, 'cursor-ew-resize'],
              ['se', selection.x + selection.w, selection.y + selection.h, 'cursor-nwse-resize'],
              ['s', selection.x + selection.w / 2, selection.y + selection.h, 'cursor-ns-resize'],
              ['sw', selection.x, selection.y + selection.h, 'cursor-nesw-resize'],
              ['w', selection.x, selection.y + selection.h / 2, 'cursor-ew-resize'],
            ] as Array<[HandleId, number, number, string]>
          ).map(([id, hx, hy, cursor]) => (
            <div
              key={id}
              onMouseDown={startResizeHandle(id)}
              className={`fixed z-20 w-2.5 h-2.5 -ml-1.5 -mt-1.5 rounded-full bg-white border border-white shadow-[0_0_0_1px_rgba(0,0,0,0.55)] ${cursor}`}
              style={{ left: hx, top: hy }}
            />
          ))}
        </>
      )}

      {/* 选中标注：虚线外框 + 控制点；可反复拖动位移 / 缩放，直到满意 */}
      {selection &&
        !isCreating &&
        (() => {
          const selected = annotations.find((a) => a.id === selectedAnnId) ?? null;
          const hovered =
            !selected && hoverAnnId ? annotations.find((a) => a.id === hoverAnnId) ?? null : null;
          const target = selected ?? hovered;
          if (!target) return null;
          const box = annotationBounds(target);
          return (
            <>
              <div
                className={`fixed z-20 pointer-events-none ${
                  selected ? 'border border-dashed border-white/95' : 'border border-white/45'
                }`}
                style={{
                  left: box.x,
                  top: box.y,
                  width: Math.max(1, box.w),
                  height: Math.max(1, box.h),
                }}
              />
              {selected &&
                annotationHandles(selected).map((handle) => (
                  <div
                    key={handle.id}
                    onMouseDown={startAnnotationHandle(selected, handle.id)}
                    className={`fixed z-20 w-2.5 h-2.5 -ml-1.5 -mt-1.5 rounded-[2px] bg-white border border-black/70 shadow-[0_0_0_1px_rgba(255,255,255,0.85)] ${handle.cursor}`}
                    style={{ left: handle.x, top: handle.y }}
                  />
                ))}
            </>
          );
        })()}

      {/* 行内文字标注输入框（兼容中文输入法，回车或点外部提交） */}
      {textInput && (
        <input
          ref={textInputRef}
          autoFocus
          value={textInput.value}
          placeholder="输入文字…"
          onMouseDown={(e) => e.stopPropagation()}
          onClick={(e) => e.stopPropagation()}
          onChange={(e) => setTextInput({ ...textInput, value: e.target.value })}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
              e.preventDefault();
              commitTextInput();
            } else if (e.key === 'Escape') {
              e.preventDefault();
              setTextInput(null);
            }
          }}
          style={{
            left: textInput.x,
            top: textInput.y,
            color,
            fontSize: `${Math.max(16, strokeWidth * 4 + 10)}px`,
          }}
          className="fixed z-30 min-w-[120px] px-2 py-0.5 rounded bg-zinc-950/80 border border-white/80 font-semibold outline-none subtitle-shadow placeholder-white/40"
        />
      )}

      {/* 录屏模式未拉框时的快捷“录制全屏”按钮 */}
      {selectorMode === 'record' && isActiveMonitor && !selection && !otherHasSelection && (
        <div
          className="fixed top-4 left-1/2 -translate-x-1/2 z-30 flex items-center gap-1.5 px-2.5 py-1.5 rounded-full bg-zinc-950/90 border border-white/15 backdrop-blur-md shadow-2xl"
          onMouseDown={(e) => e.stopPropagation()}
          onMouseLeave={hideTip}
        >
          <button
            onClick={() => {
              hideTip();
              setSelection({ x: 0, y: 0, w: window.innerWidth, h: window.innerHeight });
              emit('selector:selection-lock', { monitorIdx, locked: true }).catch(() => {});
            }}
            className="px-2.5 py-1 rounded-full bg-white/[0.08] hover:bg-white/[0.15] text-xs text-zinc-100 inline-flex items-center gap-1.5 cursor-pointer transition"
          >
            <Maximize2 className="w-3.5 h-3.5 text-white" />
            选定当前全屏
          </button>
          <button
            onClick={() => invoke('cancel_screenshot')}
            className="p-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-white/10 cursor-pointer"
            {...tipBind('取消', 'Esc')}
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      )}

      {/* 极简一体化悬浮操作工具栏（录屏模式 / 截图与识字模式，支持拖拽移动避免遮挡标注区域） */}
      {toolbarPos && selectorMode === 'record' && (
        <div
          ref={toolbarRef}
          className={`fixed z-30 flex items-center gap-1.5 px-2 py-1.5 rounded-xl bg-zinc-950/92 border border-white/15 backdrop-blur-md shadow-2xl text-zinc-200 select-none ${
            isDraggingToolbar ? 'cursor-grabbing' : 'cursor-grab'
          }`}
          style={{ left: toolbarPos.left, top: toolbarPos.top }}
          onMouseDown={onToolbarMouseDown}
          onMouseLeave={hideTip}
        >
          <div
            className="flex items-center pr-0.5 text-zinc-500 hover:text-zinc-300"
            {...tipBind('拖动工具栏')}
          >
            <GripVertical className="w-3.5 h-3.5" />
          </div>
          <div className="flex items-center rounded-lg bg-white/[0.06] p-0.5 text-[11px] font-mono">
            <button
              onClick={() => setRecFormat('mp4')}
              className={`px-2 py-1 rounded-md cursor-pointer transition ${
                recFormat === 'mp4'
                  ? 'bg-white/15 text-white font-semibold'
                  : 'text-zinc-400 hover:text-zinc-200'
              }`}
              {...tipBind('MP4 高清视频')}
            >
              MP4
            </button>
            <button
              onClick={() => setRecFormat('gif')}
              className={`px-2 py-1 rounded-md cursor-pointer transition ${
                recFormat === 'gif'
                  ? 'bg-white/15 text-white font-semibold'
                  : 'text-zinc-400 hover:text-zinc-200'
              }`}
              {...tipBind('GIF 动图')}
            >
              GIF
            </button>
          </div>

          {recFormat === 'mp4' && (
            <button
              onClick={() => setRecAudio((v) => !v)}
              className={`px-2 py-1.5 rounded-lg text-xs inline-flex items-center gap-1 cursor-pointer transition ${
                recAudio
                  ? 'bg-white/[0.08] text-zinc-100 hover:bg-white/[0.14]'
                  : 'text-zinc-500 hover:bg-white/[0.06]'
              }`}
              {...tipBind(recAudio ? '录制系统声音' : '仅录画面（静音）')}
            >
              {recAudio ? (
                <Volume2 className="w-3.5 h-3.5 text-white" />
              ) : (
                <VolumeX className="w-3.5 h-3.5" />
              )}
              <span>{recAudio ? '声音' : '静音'}</span>
            </button>
          )}

          <span className="inline-flex" {...tipBind('开始录制', 'Enter')}>
            <button
              disabled={busy}
              onClick={handleStartRecord}
              className="px-2.5 py-1.5 rounded-lg bg-white hover:bg-white text-zinc-950 font-semibold text-xs inline-flex items-center gap-1.5 cursor-pointer transition"
            >
              <Circle className="w-3 h-3 fill-current" />
              开始录制
            </button>
          </span>

          <button
            onClick={() => invoke('cancel_screenshot')}
            className="p-1.5 rounded-lg text-zinc-400 hover:bg-white/12 hover:text-white cursor-pointer"
            {...tipBind('取消', 'Esc')}
          >
            <X className="w-4 h-4" />
          </button>
        </div>
      )}

      {toolbarPos && selectorMode === 'screenshot' && (
        <div
          ref={toolbarRef}
          className={`fixed z-30 flex items-center gap-1 px-2 py-1.5 rounded-xl bg-zinc-950/92 border border-white/15 backdrop-blur-md shadow-2xl text-zinc-200 select-none ${
            isDraggingToolbar ? 'cursor-grabbing' : 'cursor-grab'
          }`}
          style={{ left: toolbarPos.left, top: toolbarPos.top }}
          onMouseDown={onToolbarMouseDown}
          onMouseLeave={hideTip}
        >
          <div
            className="flex items-center pr-0.5 text-zinc-500 hover:text-zinc-300"
            {...tipBind('拖动工具栏')}
          >
            <GripVertical className="w-3.5 h-3.5" />
          </div>
          {(
            [
              ['select', MousePointer2, '选择 / 编辑标注'],
              ['rect', Square, '矩形'],
              ['arrow', ArrowUpRight, '箭头'],
              ['pen', Pencil, '画笔'],
              ['mosaic', Grid2x2, '马赛克'],
              ['text', Type, '文字'],
            ] as const
          ).map(([id, Icon, label]) => (
            <button
              key={id}
              onClick={() => {
                if (textInput) commitTextInput();
                setTool((cur) => (cur === id ? 'select' : id));
              }}
              className={`p-1.5 rounded-lg transition cursor-pointer ${
                tool === id
                  ? 'bg-white/20 text-white'
                  : 'text-zinc-300 hover:bg-white/10'
              }`}
              {...tipBind(label)}
            >
              <Icon className="w-4 h-4" />
            </button>
          ))}

          {/* 颜色与粗细紧凑选项（绘制新标注，或选中已有标注后直接改它） */}
          {(tool !== 'select' || selectedAnnId) && (
            <>
              <div className="w-px h-4 bg-white/15 mx-0.5" />
              {tool !== 'mosaic' && (
                <div className="flex items-center gap-1 px-0.5">
                  {COLORS.map((c) => (
                    <button
                      key={c}
                      onClick={() => {
                        setColor(c);
                        applyStyleToSelection(c, strokeWidth);
                      }}
                      className={`w-3.5 h-3.5 rounded-full cursor-pointer transition ${
                        color === c ? 'ring-2 ring-white scale-110' : 'opacity-75 hover:opacity-100'
                      }`}
                      style={{ backgroundColor: c }}
                      {...tipBind('标注颜色')}
                    />
                  ))}
                </div>
              )}
              <div className="flex items-center gap-1 px-1">
                {STROKE_WIDTHS.map((w) => (
                  <button
                    key={w}
                    onClick={() => {
                      setStrokeWidth(w);
                      applyStyleToSelection(color, w);
                    }}
                    className={`w-4 h-4 rounded flex items-center justify-center cursor-pointer ${
                      strokeWidth === w ? 'bg-white/20' : 'hover:bg-white/10'
                    }`}
                    {...tipBind(w === 2 ? '细线条' : w === 4 ? '中等线条' : '粗线条')}
                  >
                    <span
                      className="rounded-full bg-zinc-200 block"
                      style={{ width: w + 2, height: w + 2 }}
                    />
                  </button>
                ))}
              </div>
            </>
          )}

          <div className="w-px h-4 bg-white/15 mx-0.5" />

          <span className="inline-flex" {...tipBind('撤销', 'Ctrl+Z')}>
            <button
              disabled={historyLen === 0}
              onClick={undoAnnotations}
              className="p-1.5 rounded-lg text-zinc-300 hover:bg-white/10 disabled:opacity-30 cursor-pointer"
            >
              <Undo2 className="w-4 h-4" />
            </button>
          </span>

          <span className="inline-flex" {...tipBind('重做', 'Ctrl+Y')}>
            <button
              disabled={futureLen === 0}
              onClick={redoAnnotations}
              className="p-1.5 rounded-lg text-zinc-300 hover:bg-white/10 disabled:opacity-30 cursor-pointer"
            >
              <Redo2 className="w-4 h-4" />
            </button>
          </span>

          <div className="w-px h-4 bg-white/15 mx-0.5" />

          <span className="inline-flex" {...tipBind('识字翻译', 'T')}>
            <button
              disabled={busy}
              onClick={handleOcrRecognize}
              className="p-1.5 rounded-lg text-zinc-200 hover:bg-white/12 cursor-pointer"
            >
              <ScanText className="w-4 h-4" />
            </button>
          </span>

          <span className="inline-flex" {...tipBind('追踪画面硬字幕')}>
            <button
              disabled={busy}
              onClick={handleOcrTrack}
              className="p-1.5 rounded-lg text-zinc-200 hover:bg-white/12 cursor-pointer"
            >
              <Subtitles className="w-4 h-4" />
            </button>
          </span>

          <div className="w-px h-4 bg-white/15 mx-0.5" />

          <span className="inline-flex" {...tipBind('贴图到桌面', 'P')}>
            <button
              disabled={busy}
              onClick={handlePin}
              className="p-1.5 rounded-lg text-zinc-200 hover:bg-white/10 cursor-pointer"
            >
              <Pin className="w-4 h-4" />
            </button>
          </span>

          <span className="inline-flex" {...tipBind('保存 PNG', 'Ctrl+S')}>
            <button
              disabled={busy}
              onClick={handleSave}
              className="p-1.5 rounded-lg text-zinc-200 hover:bg-white/10 cursor-pointer"
            >
              <Download className="w-4 h-4" />
            </button>
          </span>

          <span className="inline-flex" {...tipBind('添加到便签')}>
            <button type="button" aria-label="添加到便签" disabled={busy}
              onClick={handleAddToNote}
              className="p-1.5 rounded-lg text-zinc-200 hover:bg-white/12 disabled:opacity-40 cursor-pointer"
            >
              <StickyNote className="w-4 h-4" />
            </button>
          </span>

          <button
            onClick={() => invoke('cancel_screenshot')}
            className="p-1.5 rounded-lg text-zinc-400 hover:bg-white/12 hover:text-white cursor-pointer"
            {...tipBind('取消', 'Esc')}
          >
            <X className="w-4 h-4" />
          </button>

          <span className="inline-flex" {...tipBind('复制到剪贴板', 'Enter')}>
            <button
              disabled={busy}
              onClick={handleCopy}
              className="ml-0.5 px-2.5 py-1.5 rounded-lg bg-white hover:bg-zinc-100 text-zinc-950 font-semibold text-xs inline-flex items-center gap-1 cursor-pointer"
            >
              <Check className="w-3.5 h-3.5 stroke-[2.5]" />
            </button>
          </span>
        </div>
      )}

      {/* 自定义即时悬浮提示（替代 WebView2 不稳定的原生 title 提示） */}
      {floatingTip && (
        <div
          className="fixed z-40 pointer-events-none px-2.5 py-1 rounded-lg bg-zinc-950/95 border border-white/15 shadow-xl text-[11px] font-medium text-zinc-100 whitespace-nowrap flex items-center gap-1.5"
          style={{
            left: Math.max(76, Math.min(window.innerWidth - 76, floatingTip.cx)),
            top: floatingTip.top > 48 ? floatingTip.top - 8 : floatingTip.bottom + 8,
            transform: floatingTip.top > 48 ? 'translate(-50%, -100%)' : 'translate(-50%, 0)',
          }}
        >
          <span>{floatingTip.label}</span>
          {floatingTip.shortcut && (
            <kbd className="px-1 py-px rounded bg-white/12 text-[10px] font-mono text-zinc-300">
              {floatingTip.shortcut}
            </kbd>
          )}
        </div>
      )}
    </div>
  );
}
