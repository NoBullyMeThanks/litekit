import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Node } from '@tiptap/core';
import { NodeViewWrapper, ReactNodeViewRenderer, type NodeViewProps } from '@tiptap/react';

const MIN_IMAGE_WIDTH = 48;
/** 默认显示高度上限：竖长图不会占满整张便签。 */
const MAX_IMAGE_HEIGHT = 220;
/** 默认显示宽度上限：即使便签被拉得很宽，图片也不会铺满正文。 */
const MAX_IMAGE_WIDTH = 360;
const EDITOR_PADDING = 32;

function availableWidth(image: HTMLImageElement): number {
  const editor = image.closest('.note-editor');
  const width = editor instanceof HTMLElement ? editor.clientWidth : 380;
  return Math.max(120, width - EDITOR_PADDING);
}

function NoteImageView({ node, selected, updateAttributes }: NodeViewProps) {
  const { imageId, mime } = node.attrs as { imageId: number; mime: string };
  const width = node.attrs.width as number | null;
  const [file, setFile] = useState<{ id: number; url: string | null } | null>(null);
  const [dragWidth, setDragWidth] = useState<number | null>(null);
  const imageRef = useRef<HTMLImageElement | null>(null);
  const displayWidth = dragWidth ?? width;

  useEffect(() => {
    let active = true;
    let objectUrl: string | undefined;
    invoke<ArrayBuffer>('note_read_image', { imageId })
      .then((bytes) => {
        if (active) {
          objectUrl = URL.createObjectURL(new Blob([bytes], { type: mime }));
          setFile({ id: imageId, url: objectUrl });
        }
      })
      .catch(() => {
        if (active) setFile({ id: imageId, url: null });
      });
    return () => {
      active = false;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [imageId, mime]);

  const current = file?.id === imageId ? file : null;

  // 首次加载时按原始比例缩放到「不超过正文宽度、不超过 220px 高」，并把宽度写进节点。
  // 写入后图片尺寸与便签窗口大小解耦：拖动便签只会改变可用空间，图片本身不再跟着缩放。
  const applyDefaultSize = () => {
    const image = imageRef.current;
    if (!image || width || !image.naturalWidth || !image.naturalHeight) return;
    const maxWidth = Math.min(availableWidth(image), MAX_IMAGE_WIDTH);
    const scale = Math.min(1, maxWidth / image.naturalWidth, MAX_IMAGE_HEIGHT / image.naturalHeight);
    const next = Math.max(MIN_IMAGE_WIDTH, Math.round(image.naturalWidth * scale));
    updateAttributes({ width: next });
  };

  const startResize = (event: React.PointerEvent<HTMLElement>, edge: 'right' | 'bottom') => {
    const image = imageRef.current;
    if (!image) return;
    event.preventDefault();
    event.stopPropagation();
    const startX = event.clientX;
    const startY = event.clientY;
    const startWidth = displayWidth ?? image.clientWidth;
    const maxWidth = availableWidth(image);
    const ratio = image.naturalWidth / Math.max(1, image.naturalHeight);
    let next = startWidth;
    let frame = 0;
    const onMove = (move: PointerEvent) => {
      // 右边缘按横向位移改宽度；下边缘按纵向位移换算成等比例宽度。
      const delta = edge === 'right' ? move.clientX - startX : (move.clientY - startY) * ratio;
      next = Math.round(Math.min(maxWidth, Math.max(MIN_IMAGE_WIDTH, startWidth + delta)));
      if (frame) return;
      // 拖动期间只做本地预览，鼠标松开时才写入节点，避免一步一个撤销记录。
      frame = window.requestAnimationFrame(() => {
        frame = 0;
        setDragWidth(next);
      });
    };
    const onUp = () => {
      if (frame) window.cancelAnimationFrame(frame);
      frame = 0;
      setDragWidth(null);
      updateAttributes({ width: next });
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  };

  return (
    <NodeViewWrapper
      as="figure"
      className={`note-image${displayWidth ? ' has-width' : ''}${selected ? ' is-selected' : ''}`}
      style={displayWidth ? { width: `${displayWidth}px` } : undefined}
    >
      {current?.url ? (
        <>
          <img
            ref={imageRef}
            src={current.url}
            alt="便签图片"
            draggable={false}
            onLoad={applyDefaultSize}
          />
          {/* 边缘即拖拽区：不额外显示手柄，只靠光标提示可以拉伸。 */}
          <span
            className="note-image-edge is-bottom"
            role="presentation"
            onPointerDown={(event) => startResize(event, 'bottom')}
          />
          <span
            className="note-image-edge is-right"
            role="presentation"
            onPointerDown={(event) => startResize(event, 'right')}
          />
        </>
      ) : (
        <span className="note-image-status">{current ? '图片无法读取' : '正在读取图片…'}</span>
      )}
    </NodeViewWrapper>
  );
}

export const NoteImage = Node.create({
  name: 'noteImage',
  group: 'block',
  atom: true,
  draggable: false,
  addAttributes() {
    return {
      imageId: { default: null },
      mime: { default: null },
      width: { default: null },
    };
  },
  renderHTML() {
    // 粘贴外部内容时，图片通过本地附件导入。
    return ['figure', '图片'];
  },
  addNodeView() {
    return ReactNodeViewRenderer(NoteImageView);
  },
});
