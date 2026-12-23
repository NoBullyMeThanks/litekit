import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { AlertCircle, CheckCircle2 } from 'lucide-react';
import type { AppSettings, ThemeMode, ToastPayload } from '../shared/types';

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

export function ToastApp() {
  const [payload, setPayload] = useState<ToastPayload | null>(null);
  const [visible, setVisible] = useState(false);
  const [theme, setTheme] = useState<ThemeMode>(getInitialThemeFromUrl);
  const fadeTimerRef = useRef<number | null>(null);

  useEffect(() => {
    const applyPayload = (next: ToastPayload) => {
      setPayload(next);
      setVisible(true);
      if (fadeTimerRef.current) window.clearTimeout(fadeTimerRef.current);
      const stayMs = Math.max(600, next.duration_ms);
      fadeTimerRef.current = window.setTimeout(() => {
        setVisible(false);
      }, stayMs);
    };

    invoke<AppSettings>('get_settings')
      .then((s) => setTheme(s.theme ?? 'light'))
      .catch(() => {});

    invoke<ToastPayload | null>('get_latest_toast')
      .then((latest) => {
        if (latest) applyPayload(latest);
      })
      .catch(() => {});

    const unlistenToast = listen<ToastPayload>('toast:show', (e) => {
      applyPayload(e.payload);
    });
    const unlistenSettings = listen<AppSettings>('settings:updated', (e) => {
      setTheme(e.payload.theme ?? 'light');
    });

    return () => {
      if (fadeTimerRef.current) window.clearTimeout(fadeTimerRef.current);
      unlistenToast.then((fn) => fn());
      unlistenSettings.then((fn) => fn());
    };
  }, []);

  if (!payload) return null;

  const isOk = payload.kind !== 'err';

  return (
    <div
      data-theme={theme}
      className="w-full h-full flex items-center justify-center p-2 pointer-events-none"
    >
      <div
        role={isOk ? 'status' : 'alert'}
        className={`max-w-full inline-flex items-center gap-2 px-3.5 py-2 rounded-full border transition-all duration-150 bg-[var(--bg-elevated)] shadow-[0_8px_24px_rgba(0,0,0,0.16)] text-[var(--text-primary)] ${
          isOk ? 'border-[var(--border-card)]' : 'border-[var(--danger-border)]'
        } ${
          visible ? 'opacity-100 translate-y-0 scale-100' : 'opacity-0 -translate-y-1.5 scale-95'
        }`}
      >
        {isOk ? (
          <CheckCircle2 className="w-4 h-4 text-[var(--text-primary)] shrink-0" />
        ) : (
          <AlertCircle className="w-4 h-4 text-[var(--danger)] shrink-0" />
        )}
        <span className="text-xs font-medium leading-snug line-clamp-2 break-words">
          {payload.message}
        </span>
      </div>
    </div>
  );
}
