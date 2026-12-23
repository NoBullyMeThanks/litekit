import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { CapturedScreenMeta } from '../shared/types';

/** 放大镜覆盖的源像素格数（11×11，中心格即取色点） */
const LOUPE_CELLS = 11;
/** 放大镜在界面上的边长（CSS px） */
const LOUPE_SIZE = 132;

interface Rgb {
  r: number;
  g: number;
  b: number;
}

function toHex({ r, g, b }: Rgb): string {
  return `#${[r, g, b].map((v) => v.toString(16).padStart(2, '0')).join('').toUpperCase()}`;
}

/**
 * 屏幕取色器（PS 吸管）：整屏显示冻结画面，鼠标移动即实时读取光标所在原生物理像素，
 * 单击把十六进制色值写入系统剪贴板并关闭；右键 / Esc 取消。
 */
export function PickerApp() {
  const params = new URLSearchParams(window.location.search);
  const monitorIdx = Number(params.get('mid') ?? '0');

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const loupeRef = useRef<HTMLCanvasElement | null>(null);
  const bitmapRef = useRef<ImageBitmap | null>(null);
  const pixelsRef = useRef<ImageData | null>(null);

  const [ready, setReady] = useState(false);
  const [cursor, setCursor] = useState<{ x: number; y: number } | null>(null);
  const [rgb, setRgb] = useState<Rgb>({ r: 0, g: 0, b: 0 });
  const [copied, setCopied] = useState(false);
  const committedRef = useRef(false);
  const rafRef = useRef<number | null>(null);
  const pendingPtRef = useRef<{ x: number; y: number } | null>(null);

  // 载入本显示器的原生 RGBA 冻结帧（与截图选区同一份抓屏数据）
  useEffect(() => {
    let active = true;
    (async () => {
      try {
        const [meta, bytes] = await Promise.all([
          invoke<CapturedScreenMeta>('get_capture_meta', { monitorIdx }),
          invoke<ArrayBuffer>('get_capture_image', { monitorIdx }),
        ]);
        if (!active) return;
        const imageData = new ImageData(new Uint8ClampedArray(bytes), meta.width, meta.height);
        pixelsRef.current = imageData;
        const bitmap = await createImageBitmap(imageData);
        if (!active) {
          bitmap.close();
          return;
        }
        bitmapRef.current = bitmap;
        setReady(true);
      } catch {
        invoke('cancel_screenshot').catch(() => {});
      }
    })();
    return () => {
      active = false;
      bitmapRef.current?.close();
    };
  }, [monitorIdx]);

  // 全屏铺满冻结画面（不做变暗，取色要看清原始颜色）
  useEffect(() => {
    if (!ready) return;
    const canvas = canvasRef.current;
    const bitmap = bitmapRef.current;
    if (!canvas || !bitmap) return;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.round(vw * dpr);
    canvas.height = Math.round(vh * dpr);
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.drawImage(bitmap, 0, 0, vw, vh);
  }, [ready]);

  // 采样光标处的原生物理像素（不是缩放后的 CSS 像素）
  const sampleAt = useCallback((clientX: number, clientY: number) => {
    const pixels = pixelsRef.current;
    const bitmap = bitmapRef.current;
    if (!pixels || !bitmap) return null;
    const scaleX = bitmap.width / window.innerWidth;
    const scaleY = bitmap.height / window.innerHeight;
    const px = Math.max(0, Math.min(bitmap.width - 1, Math.floor(clientX * scaleX)));
    const py = Math.max(0, Math.min(bitmap.height - 1, Math.floor(clientY * scaleY)));
    const offset = (py * pixels.width + px) * 4;
    setRgb({ r: pixels.data[offset], g: pixels.data[offset + 1], b: pixels.data[offset + 2] });
    return { px, py };
  }, []);

  // 放大镜：仅在尺寸变化时分配画布缓冲区，使用单次 GPU nearest-neighbor drawImage 替代 121 次 fillRect
  useEffect(() => {
    if (!ready || !cursor) return;
    const canvas = loupeRef.current;
    const pixels = pixelsRef.current;
    const bitmap = bitmapRef.current;
    if (!canvas || !pixels || !bitmap) return;

    const dpr = window.devicePixelRatio || 1;
    const targetPx = Math.round(LOUPE_SIZE * dpr);
    if (canvas.width !== targetPx || canvas.height !== targetPx) {
      canvas.width = targetPx;
      canvas.height = targetPx;
    }
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.imageSmoothingEnabled = false;

    const half = Math.floor(LOUPE_CELLS / 2);
    const cell = LOUPE_SIZE / LOUPE_CELLS;
    const centerX = Math.max(
      0,
      Math.min(bitmap.width - 1, Math.floor((cursor.x * bitmap.width) / window.innerWidth)),
    );
    const centerY = Math.max(
      0,
      Math.min(bitmap.height - 1, Math.floor((cursor.y * bitmap.height) / window.innerHeight)),
    );

    const sx = centerX - half;
    const sy = centerY - half;
    if (sx >= 0 && sy >= 0 && sx + LOUPE_CELLS <= bitmap.width && sy + LOUPE_CELLS <= bitmap.height) {
      ctx.drawImage(bitmap, sx, sy, LOUPE_CELLS, LOUPE_CELLS, 0, 0, LOUPE_SIZE, LOUPE_SIZE);
    } else {
      ctx.fillStyle = '#09090b';
      ctx.fillRect(0, 0, LOUPE_SIZE, LOUPE_SIZE);
      const clx = Math.max(0, sx);
      const cly = Math.max(0, sy);
      const crx = Math.min(bitmap.width, sx + LOUPE_CELLS);
      const cry = Math.min(bitmap.height, sy + LOUPE_CELLS);
      if (crx > clx && cry > cly) {
        ctx.drawImage(
          bitmap,
          clx,
          cly,
          crx - clx,
          cry - cly,
          (clx - sx) * cell,
          (cly - sy) * cell,
          (crx - clx) * cell,
          (cry - cly) * cell,
        );
      }
    }

    ctx.strokeStyle = 'rgba(0, 0, 0, 0.9)';
    ctx.lineWidth = 2;
    ctx.strokeRect(half * cell + 1, half * cell + 1, cell - 2, cell - 2);
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.95)';
    ctx.lineWidth = 1;
    ctx.strokeRect(half * cell, half * cell, cell, cell);
  }, [cursor, ready]);

  useEffect(() => {
    return () => {
      if (rafRef.current !== null) window.cancelAnimationFrame(rafRef.current);
    };
  }, []);

  // 完成取色：写剪贴板 → 关闭全屏层 → 弹一条确认提示
  const finish = useCallback(async () => {
    if (committedRef.current) return;
    committedRef.current = true;
    setCopied(true);
    const hex = toHex(rgb);
    try {
      await invoke('copy_clipboard_text', { text: hex });
      await invoke('show_toast', { kind: 'ok', message: `已复制 ${hex}`, durationMs: 1800 }).catch(
        () => {},
      );
    } catch {
      // 剪贴板失败也要把界面关掉，避免卡在全屏取色层
    }
    await new Promise((resolve) => setTimeout(resolve, 180));
    invoke('cancel_screenshot').catch(() => {});
  }, [rgb]);

  const cancel = useCallback(() => {
    invoke('cancel_screenshot').catch(() => {});
  }, []);

  // Esc 取消；Ctrl/Cmd+C 直接复制当前色值
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        cancel();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'c' && cursor) {
        e.preventDefault();
        finish();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [cancel, finish, cursor]);

  const hex = toHex(rgb);
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const GAP = 20;
  const READOUT_W = 240;
  const READOUT_H = 96;

  // 放大镜跟随光标，靠边自动翻到另一侧；读数卡片排在其下方，空间不足则翻到上方
  const loupeLeft = cursor
    ? cursor.x + GAP + LOUPE_SIZE > vw
      ? cursor.x - GAP - LOUPE_SIZE
      : cursor.x + GAP
    : 0;
  const loupeTop = cursor
    ? cursor.y + GAP + LOUPE_SIZE > vh
      ? cursor.y - GAP - LOUPE_SIZE
      : cursor.y + GAP
    : 0;
  const readoutBelow = loupeTop + LOUPE_SIZE + 8 + READOUT_H <= vh - 8;
  const readoutTop = cursor
    ? readoutBelow
      ? loupeTop + LOUPE_SIZE + 8
      : Math.max(8, loupeTop - READOUT_H - 8)
    : 0;
  const readoutLeft = cursor ? Math.max(8, Math.min(vw - READOUT_W - 8, loupeLeft)) : 0;

  return (
    <div
      className={`relative w-full h-full overflow-hidden ${cursor ? 'cursor-none' : 'cursor-crosshair'}`}
      onMouseMove={(e) => {
        pendingPtRef.current = { x: e.clientX, y: e.clientY };
        if (rafRef.current === null) {
          rafRef.current = window.requestAnimationFrame(() => {
            rafRef.current = null;
            const pt = pendingPtRef.current;
            if (!pt) return;
            setCursor(pt);
            sampleAt(pt.x, pt.y);
          });
        }
      }}
      onMouseLeave={() => setCursor(null)}
      onMouseDown={(e) => {
        if (e.button === 0 && cursor) {
          e.preventDefault();
          finish();
        }
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        cancel();
      }}
    >
      <canvas ref={canvasRef} className="block w-full h-full" />

      {!cursor && ready && (
        <div className="fixed top-6 left-1/2 -translate-x-1/2 px-3 py-1.5 rounded-full bg-zinc-950/90 border border-white/15 text-[12px] text-zinc-100 shadow-xl">
          移动鼠标取色 · 单击复制 HEX · Esc 取消
        </div>
      )}

      {cursor && (
        <>
          {/* 十字准星 */}
          <div
            className="fixed pointer-events-none bg-white/70 mix-blend-difference"
            style={{ left: 0, top: cursor.y, width: vw, height: 1 }}
          />
          <div
            className="fixed pointer-events-none bg-white/70 mix-blend-difference"
            style={{ left: cursor.x, top: 0, width: 1, height: vh }}
          />

          {/* 放大镜 */}
          <canvas
            ref={loupeRef}
            className="fixed pointer-events-none rounded-md border border-white/70 shadow-[0_6px_24px_rgba(0,0,0,0.55)]"
            style={{
              left: loupeLeft,
              top: loupeTop,
              width: LOUPE_SIZE,
              height: LOUPE_SIZE,
            }}
          />

          {/* 色值读数 */}
          <div
            className="fixed pointer-events-none w-[240px] px-3 py-2 rounded-xl bg-zinc-950/92 border border-white/15 backdrop-blur-md shadow-2xl text-zinc-100"
            style={{ left: readoutLeft, top: readoutTop }}
          >
            <div className="flex items-center gap-2">
              <span
                className="w-7 h-7 rounded-md border border-white/30 shrink-0"
                style={{ backgroundColor: hex }}
              />
              <div className="min-w-0">
                <div className="text-[13px] font-mono tabular-nums font-semibold tracking-wide">
                  {hex}
                </div>
                <div className="text-[11px] font-mono tabular-nums text-zinc-300">
                  RGB({rgb.r}, {rgb.g}, {rgb.b})
                </div>
              </div>
            </div>
            <div className="mt-1.5 text-[10.5px] text-zinc-400">
              {copied ? '已复制到剪贴板' : '单击复制 · 右键取消'}
            </div>
          </div>
        </>
      )}
    </div>
  );
}
