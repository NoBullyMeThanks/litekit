import React, { useEffect, useLayoutEffect, useRef, useState } from 'react';

/**
 * 固定尺寸卡片流式容器 + FLIP 平滑位移动画：
 * 当窗口缩放导致卡片从第二行自动移至第一行（或换行）时，自动以 60fps 丝滑过渡到新位置，
 * 同时不干扰卡片自身的 hover 悬浮动效与键盘焦点顺序。
 */
export function FlipFlow({
  className = '',
  children,
}: {
  className?: string;
  children: React.ReactNode;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const prevPosRef = useRef<Map<HTMLElement, { left: number; top: number }>>(new Map());

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    const snapshot = () => {
      const map = new Map<HTMLElement, { left: number; top: number }>();
      Array.from(container.children).forEach((node) => {
        if (node instanceof HTMLElement) {
          map.set(node, { left: node.offsetLeft, top: node.offsetTop });
        }
      });
      prevPosRef.current = map;
    };

    snapshot();

    const ro = new ResizeObserver(() => {
      const prev = prevPosRef.current;
      const next = new Map<HTMLElement, { left: number; top: number }>();
      const moved: Array<{ el: HTMLElement; dx: number; dy: number }> = [];

      Array.from(container.children).forEach((node) => {
        if (!(node instanceof HTMLElement)) return;
        const left = node.offsetLeft;
        const top = node.offsetTop;
        next.set(node, { left, top });
        const old = prev.get(node);
        if (old) {
          const dx = old.left - left;
          const dy = old.top - top;
          if (Math.abs(dx) > 1 || Math.abs(dy) > 1) {
            moved.push({ el: node, dx, dy });
          }
        }
      });

      prevPosRef.current = next;
      if (moved.length === 0) return;

      for (const { el, dx, dy } of moved) {
        el.style.transition = 'none';
        el.style.transform = `translate3d(${dx}px, ${dy}px, 0)`;
      }

      // 强制浏览器提交起始位置，再开启平滑过渡
      void container.offsetHeight;

      for (const { el } of moved) {
        el.style.transition = 'transform 320ms cubic-bezier(0.22, 1, 0.36, 1)';
        el.style.transform = '';
        const cleanup = (ev: TransitionEvent) => {
          if (ev.propertyName !== 'transform') return;
          el.style.transition = '';
          el.removeEventListener('transitionend', cleanup);
        };
        el.addEventListener('transitionend', cleanup);
      }
    });

    ro.observe(container);
    return () => ro.disconnect();
  }, [children]);

  return (
    <div ref={containerRef} className={className}>
      {children}
    </div>
  );
}

/**
 * 固定宽度瀑布流布局（最短列算法 + 平滑位移动画）：
 * 彻底消除不同高度区块并排时产生的底部大片空白，同时在窗口拉伸/全屏时丝滑重排。
 */
export function MasonryLayout({
  columnWidth,
  gap = 20,
  className = '',
  children,
}: {
  columnWidth: number;
  gap?: number;
  className?: string;
  children: React.ReactNode;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [totalHeight, setTotalHeight] = useState(0);
  const animatedRef = useRef(false);

  const items = React.Children.toArray(children);

  useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    const layout = (animate: boolean) => {
      const availW = container.clientWidth;
      if (availW <= 0) return;

      const cols = Math.max(1, Math.floor((availW + gap) / (columnWidth + gap)));
      const effectiveW = Math.min(columnWidth, availW);
      const colHeights = new Array<number>(cols).fill(0);

      Array.from(container.children).forEach((node) => {
        if (!(node instanceof HTMLElement)) return;
        node.style.width = `${effectiveW}px`;

        // 选取当前最短列放置该区块，避免出现大块垂直空白
        let targetCol = 0;
        for (let c = 1; c < cols; c++) {
          if (colHeights[c] < colHeights[targetCol]) {
            targetCol = c;
          }
        }

        const x = targetCol * (effectiveW + gap);
        const y = colHeights[targetCol];
        const h = node.offsetHeight;

        node.style.transition = animate
          ? 'transform 320ms cubic-bezier(0.22, 1, 0.36, 1)'
          : 'none';
        node.style.transform = `translate3d(${x}px, ${y}px, 0)`;
        colHeights[targetCol] = y + h + gap;
      });

      const maxH = Math.max(0, ...colHeights.map((h) => (h > 0 ? h - gap : 0)));
      setTotalHeight(maxH);
    };

    layout(animatedRef.current);
    const rafId = window.requestAnimationFrame(() => {
      animatedRef.current = true;
    });

    const ro = new ResizeObserver(() => {
      layout(animatedRef.current);
    });
    ro.observe(container);
    Array.from(container.children).forEach((node) => {
      if (node instanceof HTMLElement) ro.observe(node);
    });

    return () => {
      window.cancelAnimationFrame(rafId);
      ro.disconnect();
    };
  }, [columnWidth, gap, items.length]);

  return (
    <div
      ref={containerRef}
      className={`relative w-full ${className}`}
      style={{ height: totalHeight > 0 ? `${totalHeight}px` : undefined }}
    >
      {items.map((child, idx) => (
        <div key={idx} className="absolute top-0 left-0 will-change-transform">
          {child}
        </div>
      ))}
    </div>
  );
}
