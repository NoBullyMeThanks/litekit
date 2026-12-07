import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { LogicalSize } from '@tauri-apps/api/dpi';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { Check, Copy, Download, Eye, X } from 'lucide-react';

export function PinApp() {
  const pinId = new URLSearchParams(window.location.search).get('id') ?? '';
  const [imgUrl, setImgUrl] = useState<string | null>(null);
  const [hovered, setHovered] = useState(false);
  const [translucent, setTranslucent] = useState(false);
  const [copied, setCopied] = useState(false);
  const aspectRef = useRef<number>(1);

  useEffect(() => {
    if (!pinId) return;
    let url: string | null = null;
    invoke<ArrayBuffer>('get_pin_image', { pinId })
      .then((bytes) => {
        const blob = new Blob([bytes], { type: 'image/png' });
        url = URL.createObjectURL(blob);
        setImgUrl(url);
      })
      .catch(() => {
        invoke('close_pin', { pinId }).catch(() => {});
      });
    return () => {
      if (url) URL.revokeObjectURL(url);
    };
  }, [pinId]);

  const handleClose = useCallback(() => {
    invoke('close_pin', { pinId }).catch(() => {});
  }, [pinId]);

  const handleCopy = useCallback(async () => {
    await invoke('copy_pin_image', { pinId }).catch(() => {});
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1200);
  }, [pinId]);

  const handleSave = useCallback(async () => {
    await invoke('save_pin_image', { pinId }).catch(() => {});
  }, [pinId]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        handleClose();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'c') {
        handleCopy();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
        e.preventDefault();
        handleSave();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [handleClose, handleCopy, handleSave]);

  const handleWheel = (e: React.WheelEvent) => {
    e.preventDefault();
    const factor = e.deltaY < 0 ? 1.08 : 0.92;
    const nextW = Math.max(80, Math.min(2200, Math.round(window.innerWidth * factor)));
    const nextH = Math.max(60, Math.round(nextW / aspectRef.current));
    getCurrentWindow().setSize(new LogicalSize(nextW, nextH)).catch(() => {});
  };

  return (
    <div
      className="relative w-full h-full overflow-hidden rounded-lg transition-opacity duration-150"
      style={{ opacity: translucent ? 0.58 : 1 }}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onWheel={handleWheel}
      onMouseDown={(e) => {
        if (e.button === 0) getCurrentWindow().startDragging().catch(() => {});
      }}
      onDoubleClick={handleClose}
    >
      {imgUrl && (
        <img
          src={imgUrl}
          alt=""
          draggable={false}
          onLoad={(e) => {
            const img = e.currentTarget;
            if (img.naturalHeight > 0) {
              aspectRef.current = img.naturalWidth / img.naturalHeight;
            }
          }}
          className={`w-full h-full object-contain block rounded-lg ring-1 transition ${
            hovered ? 'ring-cyan-400/80' : 'ring-white/25'
          }`}
        />
      )}

      {/* 悬停右上角极简操作条 */}
      <div
        onMouseDown={(e) => e.stopPropagation()}
        onDoubleClick={(e) => e.stopPropagation()}
        className={`absolute top-1.5 right-1.5 flex items-center gap-0.5 px-1 py-0.5 rounded-lg bg-zinc-950/85 border border-white/15 backdrop-blur transition-opacity duration-150 ${
          hovered ? 'opacity-100' : 'opacity-0 pointer-events-none'
        }`}
      >
        <button
          onClick={() => setTranslucent((v) => !v)}
          className={`p-1 rounded cursor-pointer ${
            translucent ? 'text-cyan-300 bg-cyan-500/20' : 'text-zinc-300 hover:bg-white/10'
          }`}
          title="切换半透明对照"
        >
          <Eye className="w-3.5 h-3.5" />
        </button>
        <button
          onClick={handleCopy}
          className="p-1 rounded text-zinc-300 hover:bg-white/10 cursor-pointer"
          title="复制 (Ctrl+C)"
        >
          {copied ? <Check className="w-3.5 h-3.5 text-emerald-400" /> : <Copy className="w-3.5 h-3.5" />}
        </button>
        <button
          onClick={handleSave}
          className="p-1 rounded text-zinc-300 hover:bg-white/10 cursor-pointer"
          title="保存 (Ctrl+S)"
        >
          <Download className="w-3.5 h-3.5" />
        </button>
        <button
          onClick={handleClose}
          className="p-1 rounded text-zinc-400 hover:bg-red-500/25 hover:text-red-300 cursor-pointer"
          title="关闭 (Esc / 双击)"
        >
          <X className="w-3.5 h-3.5" />
        </button>
      </div>
    </div>
  );
}
