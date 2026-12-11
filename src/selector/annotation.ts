/**
 * 截图标注对象模型（纯几何 / 纯函数，不依赖 React 与 canvas 上下文）。
 *
 * 标注都是矢量对象，因此天然支持「画完再改」：选中 → 拖动位移 / 拖控制点缩放 → 再改，
 * 直到满意为止；最终导出时按同样几何重新绘制到物理分辨率画布上，不会因反复编辑损失画质。
 */

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Point {
  x: number;
  y: number;
}

export type HandleId = 'nw' | 'n' | 'ne' | 'e' | 'se' | 's' | 'sw' | 'w';

interface AnnotationBase {
  /** 稳定标识：选中态、拖拽目标、删除都靠它定位 */
  id: string;
}

export type Annotation =
  | (AnnotationBase & { kind: 'rect'; x: number; y: number; w: number; h: number; color: string; width: number })
  | (AnnotationBase & { kind: 'arrow'; x1: number; y1: number; x2: number; y2: number; color: string; width: number })
  | (AnnotationBase & { kind: 'pen'; points: Point[]; color: string; width: number })
  | (AnnotationBase & { kind: 'mosaic'; points: Point[]; brushSize: number })
  | (AnnotationBase & { kind: 'text'; x: number; y: number; text: string; color: string; fontSize: number });

export type AnnotationKind = Annotation['kind'];

let annSeq = 0;

/** 生成标注唯一 id（同一页面会话内单调递增，足够稳定） */
export function nextAnnotationId(): string {
  annSeq += 1;
  return `ann-${annSeq}`;
}

export function normalizeRect(x1: number, y1: number, x2: number, y2: number): Rect {
  return {
    x: Math.min(x1, x2),
    y: Math.min(y1, y2),
    w: Math.abs(x2 - x1),
    h: Math.abs(y2 - y1),
  };
}

const measureCanvas = typeof document !== 'undefined' ? document.createElement('canvas') : null;
const measureCtx = measureCanvas ? measureCanvas.getContext('2d') : null;

/** 文字标注的外框尺寸（与画布渲染所用字体保持一致） */
export function textAnnotationSize(fontSize: number, text: string): { w: number; h: number } {
  const h = fontSize * 1.28;
  if (!measureCtx) return { w: Math.max(fontSize, text.length * fontSize * 0.62), h };
  measureCtx.font = `600 ${fontSize}px "Segoe UI", "Microsoft YaHei UI", sans-serif`;
  const metrics = measureCtx.measureText(text.length > 0 ? text : ' ');
  return { w: Math.max(fontSize * 0.5, metrics.width), h };
}

/** 标注的轴对齐外框（用于绘制虚线选中框、缩放手柄与拖拽钳制） */
export function annotationBounds(ann: Annotation): Rect {
  switch (ann.kind) {
    case 'rect': {
      const r = normalizeRect(ann.x, ann.y, ann.x + ann.w, ann.y + ann.h);
      return r;
    }
    case 'arrow': {
      const r = normalizeRect(ann.x1, ann.y1, ann.x2, ann.y2);
      return { ...r, w: Math.max(1, r.w), h: Math.max(1, r.h) };
    }
    case 'pen':
    case 'mosaic': {
      if (ann.points.length === 0) {
        return { x: 0, y: 0, w: 1, h: 1 };
      }
      let minX = ann.points[0].x;
      let minY = ann.points[0].y;
      let maxX = minX;
      let maxY = minY;
      for (const p of ann.points) {
        if (p.x < minX) minX = p.x;
        if (p.y < minY) minY = p.y;
        if (p.x > maxX) maxX = p.x;
        if (p.y > maxY) maxY = p.y;
      }
      return { x: minX, y: minY, w: Math.max(1, maxX - minX), h: Math.max(1, maxY - minY) };
    }
    case 'text': {
      const size = textAnnotationSize(ann.fontSize, ann.text);
      return { x: ann.x, y: ann.y, w: size.w, h: size.h };
    }
  }
}

function pointToSegmentDistance(
  px: number,
  py: number,
  x1: number,
  y1: number,
  x2: number,
  y2: number,
): number {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const lenSq = dx * dx + dy * dy;
  if (lenSq <= 0.0001) return Math.hypot(px - x1, py - y1);
  let t = ((px - x1) * dx + (py - y1) * dy) / lenSq;
  t = Math.max(0, Math.min(1, t));
  return Math.hypot(px - (x1 + t * dx), py - (y1 + t * dy));
}

function polylineDistance(points: Point[], px: number, py: number): number {
  if (points.length === 0) return Number.POSITIVE_INFINITY;
  if (points.length === 1) return Math.hypot(px - points[0].x, py - points[0].y);
  let best = Number.POSITIVE_INFINITY;
  for (let i = 1; i < points.length; i += 1) {
    const d = pointToSegmentDistance(px, py, points[i - 1].x, points[i - 1].y, points[i].x, points[i].y);
    if (d < best) best = d;
  }
  return best;
}

function insideRect(r: Rect, x: number, y: number, slack = 0): boolean {
  return x >= r.x - slack && x <= r.x + r.w + slack && y >= r.y - slack && y <= r.y + r.h + slack;
}

/** 命中测试：判断某个屏幕坐标是否点到了该标注（容差按线宽自适应，细线也好点中） */
export function hitTestAnnotation(ann: Annotation, x: number, y: number): boolean {
  switch (ann.kind) {
    case 'rect':
      return insideRect(annotationBounds(ann), x, y, 3);
    case 'arrow':
      return pointToSegmentDistance(x, y, ann.x1, ann.y1, ann.x2, ann.y2) <= Math.max(7, ann.width + 4);
    case 'pen':
      return polylineDistance(ann.points, x, y) <= Math.max(7, ann.width + 5);
    case 'mosaic':
      return polylineDistance(ann.points, x, y) <= Math.max(8, ann.brushSize / 2 + 2);
    case 'text':
      return insideRect(annotationBounds(ann), x, y, 3);
  }
}

/** 在标注列表里自顶向下找到第一个命中的对象 */
export function findTopAnnotationAt(annotations: Annotation[], x: number, y: number): Annotation | null {
  for (let i = annotations.length - 1; i >= 0; i -= 1) {
    if (hitTestAnnotation(annotations[i], x, y)) return annotations[i];
  }
  return null;
}

/** 点到矩形四边的最近距离（点在内部时算到最近边的距离） */
function distanceToRectBorder(r: Rect, x: number, y: number): number {
  const outsideX = Math.max(r.x - x, 0, x - (r.x + r.w));
  const outsideY = Math.max(r.y - y, 0, y - (r.y + r.h));
  if (outsideX > 0 || outsideY > 0) return Math.hypot(outsideX, outsideY);
  return Math.min(x - r.x, r.x + r.w - x, y - r.y, r.y + r.h - y);
}

/**
 * 「描边」命中测试：只认线条本身，不认空心区域。
 * 这样即使在绘制工具下，也不会因为点进一个空心矩形内部就误移动它，仍然可以继续画新标注。
 */
export function hitTestAnnotationStroke(ann: Annotation, x: number, y: number): boolean {
  switch (ann.kind) {
    case 'rect':
      return distanceToRectBorder(annotationBounds(ann), x, y) <= Math.max(7, ann.width + 5);
    case 'arrow':
      return pointToSegmentDistance(x, y, ann.x1, ann.y1, ann.x2, ann.y2) <= Math.max(7, ann.width + 4);
    case 'pen':
      return polylineDistance(ann.points, x, y) <= Math.max(7, ann.width + 5);
    case 'mosaic':
      return polylineDistance(ann.points, x, y) <= Math.max(8, ann.brushSize / 2 + 2);
    case 'text':
      // 文字是实心对象，没有"描边"概念，按外框命中
      return insideRect(annotationBounds(ann), x, y, 3);
  }
}

export function findTopAnnotationStrokeAt(
  annotations: Annotation[],
  x: number,
  y: number,
): Annotation | null {
  for (let i = annotations.length - 1; i >= 0; i -= 1) {
    if (hitTestAnnotationStroke(annotations[i], x, y)) return annotations[i];
  }
  return null;
}

/** 点是否落在某个标注的外框内（已选中对象允许整块拖动时使用） */
export function isInsideAnnotation(ann: Annotation, x: number, y: number): boolean {
  return insideRect(annotationBounds(ann), x, y, 2);
}

export function translateAnnotation(ann: Annotation, dx: number, dy: number): Annotation {
  switch (ann.kind) {
    case 'rect':
      return { ...ann, x: ann.x + dx, y: ann.y + dy };
    case 'arrow':
      return { ...ann, x1: ann.x1 + dx, y1: ann.y1 + dy, x2: ann.x2 + dx, y2: ann.y2 + dy };
    case 'pen':
    case 'mosaic':
      return { ...ann, points: ann.points.map((p) => ({ x: p.x + dx, y: p.y + dy })) };
    case 'text':
      return { ...ann, x: ann.x + dx, y: ann.y + dy };
  }
}

function remap(value: number, fromStart: number, fromSize: number, toStart: number, toSize: number): number {
  if (Math.abs(fromSize) < 0.0001) return toStart;
  return toStart + ((value - fromStart) / fromSize) * toSize;
}

/** 把标注从 from 外框等比/非等比映射到 to 外框（拖动控制点缩放时使用） */
export function scaleAnnotation(ann: Annotation, from: Rect, to: Rect): Annotation {
  const sx = from.w > 0.0001 ? to.w / from.w : 1;
  const sy = from.h > 0.0001 ? to.h / from.h : 1;
  const mapX = (x: number) => remap(x, from.x, from.w, to.x, to.w);
  const mapY = (y: number) => remap(y, from.y, from.h, to.y, to.h);

  switch (ann.kind) {
    case 'rect':
      return { ...ann, x: mapX(ann.x), y: mapY(ann.y), w: Math.max(2, ann.w * sx), h: Math.max(2, ann.h * sy) };
    case 'arrow':
      return { ...ann, x1: mapX(ann.x1), y1: mapY(ann.y1), x2: mapX(ann.x2), y2: mapY(ann.y2) };
    case 'pen':
    case 'mosaic':
      return { ...ann, points: ann.points.map((p) => ({ x: mapX(p.x), y: mapY(p.y) })) };
    case 'text': {
      const nextFont = Math.max(10, Math.round(ann.fontSize * Math.min(sx, sy) * 10) / 10);
      return { ...ann, x: mapX(ann.x), y: mapY(ann.y), fontSize: nextFont };
    }
  }
}

/** 拖动箭头端点（箭头不是矩形缩放，而是两端各自可拖） */
export function moveArrowEndpoint(
  ann: Extract<Annotation, { kind: 'arrow' }>,
  which: 'start' | 'end',
  x: number,
  y: number,
): Annotation {
  return which === 'start' ? { ...ann, x1: x, y1: y } : { ...ann, x2: x, y2: y };
}

/** 按外框位置拖拽控制点后得到的新外框（与选区缩放的算法保持一致） */
export function resizeBoundsByHandle(
  orig: Rect,
  handle: HandleId,
  dx: number,
  dy: number,
  minSize = 8,
): Rect {
  let left = orig.x;
  let top = orig.y;
  let right = orig.x + orig.w;
  let bottom = orig.y + orig.h;

  if (handle.includes('w')) left += dx;
  if (handle.includes('e')) right += dx;
  if (handle.includes('n')) top += dy;
  if (handle.includes('s')) bottom += dy;

  if (right - left < minSize) {
    if (handle.includes('w')) left = right - minSize;
    else right = left + minSize;
  }
  if (bottom - top < minSize) {
    if (handle.includes('n')) top = bottom - minSize;
    else bottom = top + minSize;
  }
  return { x: left, y: top, w: right - left, h: bottom - top };
}

/** 把外框钳制进选区，避免标注被拖到选区外看不见 */
export function clampBoundsToArea(bounds: Rect, area: Rect): Rect {
  const w = Math.min(bounds.w, area.w);
  const h = Math.min(bounds.h, area.h);
  return {
    x: Math.max(area.x, Math.min(bounds.x, area.x + area.w - w)),
    y: Math.max(area.y, Math.min(bounds.y, area.y + area.h - h)),
    w,
    h,
  };
}

/** 选中标注后渲染哪些控制点（矩形 8 个；箭头两个端点；其余四角） */
export function annotationHandles(ann: Annotation): Array<{ id: HandleId; x: number; y: number; cursor: string }> {
  const b = annotationBounds(ann);
  if (ann.kind === 'arrow') {
    return [
      { id: 'nw', x: ann.x1, y: ann.y1, cursor: 'cursor-crosshair' },
      { id: 'se', x: ann.x2, y: ann.y2, cursor: 'cursor-crosshair' },
    ];
  }
  if (ann.kind === 'rect') {
    return [
      { id: 'nw', x: b.x, y: b.y, cursor: 'cursor-nwse-resize' },
      { id: 'n', x: b.x + b.w / 2, y: b.y, cursor: 'cursor-ns-resize' },
      { id: 'ne', x: b.x + b.w, y: b.y, cursor: 'cursor-nesw-resize' },
      { id: 'e', x: b.x + b.w, y: b.y + b.h / 2, cursor: 'cursor-ew-resize' },
      { id: 'se', x: b.x + b.w, y: b.y + b.h, cursor: 'cursor-nwse-resize' },
      { id: 's', x: b.x + b.w / 2, y: b.y + b.h, cursor: 'cursor-ns-resize' },
      { id: 'sw', x: b.x, y: b.y + b.h, cursor: 'cursor-nesw-resize' },
      { id: 'w', x: b.x, y: b.y + b.h / 2, cursor: 'cursor-ew-resize' },
    ];
  }
  return [
    { id: 'nw', x: b.x, y: b.y, cursor: 'cursor-nwse-resize' },
    { id: 'ne', x: b.x + b.w, y: b.y, cursor: 'cursor-nesw-resize' },
    { id: 'se', x: b.x + b.w, y: b.y + b.h, cursor: 'cursor-nwse-resize' },
    { id: 'sw', x: b.x, y: b.y + b.h, cursor: 'cursor-nesw-resize' },
  ];
}

/** 把当前选中的颜色/线宽应用到某个标注（选中后改样式 = 改这个对象） */
export function restyleAnnotation(
  ann: Annotation,
  color: string,
  strokeWidth: number,
): Annotation {
  switch (ann.kind) {
    case 'rect':
    case 'arrow':
    case 'pen':
      return { ...ann, color, width: strokeWidth };
    case 'mosaic':
      return { ...ann, brushSize: strokeWidth * 5 + 8 };
    case 'text':
      return { ...ann, color, fontSize: Math.max(16, strokeWidth * 4 + 10) };
  }
}
