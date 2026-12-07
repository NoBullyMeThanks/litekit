import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Check, ChevronDown } from 'lucide-react';

export interface SelectOption<T extends string | number = string> {
  value: T;
  label: string;
}

export function ThemedSelect<T extends string | number>({
  value,
  options,
  onChange,
  isLight,
  className = '',
}: {
  value: T;
  options: Array<SelectOption<T>>;
  onChange: (next: T) => void;
  isLight: boolean;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState<{
    top: number;
    left: number;
    width: number;
    openUp: boolean;
  } | null>(null);

  const selected = options.find((o) => o.value === value) ?? options[0];

  const updatePos = () => {
    const btn = triggerRef.current;
    if (!btn) return;
    const rect = btn.getBoundingClientRect();
    const estHeight = Math.min(240, options.length * 34 + 12);
    const spaceBelow = window.innerHeight - rect.bottom;
    const openUp = spaceBelow < estHeight + 12 && rect.top > spaceBelow;
    setPos({
      top: openUp ? rect.top - 6 : rect.bottom + 6,
      left: rect.left,
      width: Math.max(rect.width, 132),
      openUp,
    });
  };

  useLayoutEffect(() => {
    if (!open) return;
    updatePos();
  }, [open, options.length]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) {
        return;
      }
      setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    const onScrollOrResize = () => updatePos();

    window.addEventListener('mousedown', onPointerDown, true);
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('resize', onScrollOrResize);
    window.addEventListener('scroll', onScrollOrResize, true);
    return () => {
      window.removeEventListener('mousedown', onPointerDown, true);
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('resize', onScrollOrResize);
      window.removeEventListener('scroll', onScrollOrResize, true);
    };
  }, [open]);

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((v) => !v)}
        className={`rounded-xl app-input px-3 py-1.5 text-xs cursor-pointer inline-flex items-center justify-between gap-2 text-left transition ${
          open ? '!border-[var(--accent-border)] ring-2 ring-[var(--accent-soft)]' : ''
        } ${className}`}
      >
        <span className="truncate text-[var(--text-primary)]">{selected?.label ?? ''}</span>
        <ChevronDown
          className={`w-3.5 h-3.5 shrink-0 text-[var(--text-muted)] transition-transform duration-150 ${
            open ? 'rotate-180' : ''
          }`}
        />
      </button>

      {open &&
        pos &&
        createPortal(
          <div
            ref={menuRef}
            data-theme={isLight ? 'light' : 'dark'}
            style={{
              position: 'fixed',
              left: `${pos.left}px`,
              top: `${pos.top}px`,
              minWidth: `${pos.width}px`,
              transform: pos.openUp ? 'translateY(-100%)' : undefined,
              zIndex: 9999,
            }}
            className={`max-h-[240px] overflow-y-auto rounded-xl border p-1 select-none ${
              isLight
                ? 'bg-white border-slate-900/12 shadow-[0_12px_30px_rgba(15,23,42,0.14)] text-slate-900'
                : 'bg-[#141822] border-white/14 shadow-[0_14px_34px_rgba(0,0,0,0.65)] text-zinc-100'
            }`}
          >
            {options.map((opt) => {
              const isSelected = opt.value === value;
              return (
                <button
                  key={String(opt.value)}
                  type="button"
                  onClick={() => {
                    onChange(opt.value);
                    setOpen(false);
                  }}
                  className={`w-full px-2.5 py-1.5 rounded-lg text-xs flex items-center justify-between gap-2 text-left transition cursor-pointer ${
                    isSelected
                      ? isLight
                        ? 'bg-blue-50 text-blue-600 font-medium'
                        : 'bg-sky-400/15 text-sky-300 font-medium'
                      : isLight
                        ? 'text-slate-700 hover:bg-slate-900/[0.05]'
                        : 'text-zinc-200 hover:bg-white/[0.07]'
                  }`}
                >
                  <span className="truncate">{opt.label}</span>
                  {isSelected && <Check className="w-3.5 h-3.5 shrink-0" />}
                </button>
              );
            })}
          </div>,
          document.body,
        )}
    </>
  );
}
