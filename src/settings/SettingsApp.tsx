import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import logo24 from '../assets/logo-24.png';
import logo48 from '../assets/logo-48.png';
import logo96 from '../assets/logo-96.png';
import logo24Dark from '../assets/logo-24-dark.png';
import logo48Dark from '../assets/logo-48-dark.png';
import logo96Dark from '../assets/logo-96-dark.png';
import { ToolArt, toolIcons } from './ToolArt';
import {
  Search,
  AlertCircle,
  AudioLines,
  BookOpen,
  Check,
  CheckCircle2,
  ChevronsUpDown,
  Cpu,
  Download,
  Feather,
  FolderCog,
  FolderOpen,
  Gauge,
  Globe,
  Loader2,
  Maximize2,
  Minimize2,
  Minus,
  Moon,
  RefreshCw,
  RotateCcw,
  ScanText,
  Settings,
  Sparkles,
  Square,
  Sun,
  Trash2,
  WifiOff,
  X,
  Zap,
} from 'lucide-react';
import { FlipFlow } from '../shared/FluidLayout';
import { ThemedSelect } from '../shared/ThemedSelect';
import type {
  AppSettings,
  AudioDeviceInfo,
  CloseAction,
  CustomApiConfig,
  DownloadProgressEvent,
  HotkeyConfig,
  LocalAsrKind,
  LocalTranslatorKind,
  ModelPackageStatus,
  RecorderResolution,
  RecorderSettingsConfig,
  RecorderStatusEvent,
  RecordingFormat,
  SubtitleStatusEvent,
  ThemeMode,
  ToastPayload,
  ToolDescriptor,
  TranslationTestResult,
  VadSensitivity,
} from '../shared/types';

type NavTab = 'toolbox' | 'models' | 'settings';
type HotkeyField = keyof HotkeyConfig;
type RunModeId = 'lightweight' | 'custom_ai' | 'offline' | 'performance';
type HighlightTarget =
  | 'custom_api'
  | 'asr_sense_voice'
  | 'asr_whisper_turbo'
  | 'translator_qwen'
  | 'dict_ecdict';

const DEFAULT_RECORDER: RecorderSettingsConfig = {
  default_format: 'mp4',
  resolution: 'original',
  mp4_fps: 30,
  mp4_bitrate_mbps: 0,
  gif_fps: 12,
  gif_max_width: 960,
  record_audio: true,
  show_cursor: true,
};

const DEFAULT_HOTKEYS: HotkeyConfig = {
  toggle_subtitle: 'Alt+4',
  toggle_click_through: 'Alt+L',
  screenshot: 'Alt+1',
  recorder: 'Alt+5',
  dictionary: 'Alt+3',
  note: 'Alt+2',
  color_picker: 'Alt+6',
};

const HOTKEY_ITEMS: Array<{ field: HotkeyField; label: string }> = [
  { field: 'screenshot', label: '截图与识字' },
  { field: 'note', label: '新建桌面便签' },
  { field: 'dictionary', label: '划词查词 / 词典' },
  { field: 'toggle_subtitle', label: '开启 / 停止实时字幕' },
  { field: 'recorder', label: '轻量录屏 / 停止' },
  { field: 'color_picker', label: '屏幕取色器' },
  { field: 'toggle_click_through', label: '切换字幕鼠标穿透' },
];

function formatTimer(sec: number): string {
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

/** 将浏览器 KeyboardEvent.code 规范映射为 Tauri global-shortcut 识别的键名 */
function mapCodeToShortcutKey(code: string): string | null {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-2])$/.test(code)) return code;
  const special: Record<string, string> = {
    Space: 'Space',
    Minus: 'Minus',
    Equal: 'Equal',
    BracketLeft: 'BracketLeft',
    BracketRight: 'BracketRight',
    Backslash: 'Backslash',
    Semicolon: 'Semicolon',
    Quote: 'Quote',
    Comma: 'Comma',
    Period: 'Period',
    Slash: 'Slash',
    Backquote: 'Backquote',
    ArrowUp: 'Up',
    ArrowDown: 'Down',
    ArrowLeft: 'Left',
    ArrowRight: 'Right',
    Insert: 'Insert',
    Delete: 'Delete',
    Home: 'Home',
    End: 'End',
    PageUp: 'PageUp',
    PageDown: 'PageDown',
  };
  return special[code] ?? null;
}

function isModifierKey(key: string): boolean {
  return key === 'Control' || key === 'Shift' || key === 'Alt' || key === 'Meta';
}

const TOOL_TAGLINES: Record<string, string> = {
  'realtime-subtitle': '系统音频实时识别与双语悬浮字幕',
  'screenshot-annotate': '标注贴图、识字翻译与硬字幕追踪',
  dictionary: '划词查词、音标发音、双语例句',
  'sticky-notes': '本地保存文字、链接和图片',
  'lightweight-recorder': '硬件加速 MP4 录屏与轻量 GIF 导出',
  'color-picker': '点取屏幕任意位置，读取 RGB 与十六进制',
  'file-transfer': '手机扫码，双向传输原文件',
};

const NAV_ITEMS: Array<{
  id: NavTab;
  label: string;
  icon?: React.ComponentType<{ className?: string }>;
  glyph?: string;
}> = [
  { id: 'toolbox', label: '工具箱', glyph: 'nav-glyph--toolbox' },
  { id: 'models', label: '模型管理', icon: Cpu },
  { id: 'settings', label: '设置', icon: Settings },
];

function ToggleSwitch({
  checked,
  onChange,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors duration-200 cursor-pointer ${
        checked ? 'bg-[var(--ink)]' : 'bg-[var(--text-muted)]'
      }`}
    >
      <span
        className={`inline-block h-3.5 w-3.5 transform rounded-full shadow-sm transition-transform duration-200 ${
          checked ? 'translate-x-4.5 bg-[var(--ink-contrast)]' : 'translate-x-1 bg-white'
        }`}
      />
    </button>
  );
}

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

export function SettingsApp() {
  const [initialTheme] = useState<ThemeMode>(getInitialThemeFromUrl);
  const [tab, setTab] = useState<NavTab>('toolbox');
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [status, setStatus] = useState<SubtitleStatusEvent>({
    running: false,
    click_through: false,
    active_engine_label: '',
    error: null,
  });
  const [recorderStatus, setRecorderStatus] = useState<RecorderStatusEvent>({
    state: 'idle',
    format: 'mp4',
    elapsed_sec: 0,
    record_audio: false,
    file_path: null,
    error: null,
  });
  const [devices, setDevices] = useState<AudioDeviceInfo[]>([]);
  const [packages, setPackages] = useState<ModelPackageStatus[]>([]);
  const [modelsDir, setModelsDir] = useState('');
  const [mediaDirs, setMediaDirs] = useState<[string, string] | null>(null);
  const [downloadingId, setDownloadingId] = useState<string | null>(null);
  const [progress, setProgress] = useState<DownloadProgressEvent | null>(null);
  const [starting, setStarting] = useState(false);

  const [recordingHotkey, setRecordingHotkey] = useState<HotkeyField | null>(null);
  const [hotkeyPreview, setHotkeyPreview] = useState<string>('');
  const recordingHotkeyRef = useRef<HotkeyField | null>(null);
  recordingHotkeyRef.current = recordingHotkey;

  const [toolQuery, setToolQuery] = useState('');
  const searchRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (tab !== 'toolbox') return;
    function focusSearch(event: KeyboardEvent) {
      if (event.ctrlKey && event.key.toLowerCase() === 'k') {
        event.preventDefault();
        searchRef.current?.focus();
      }
    }
    window.addEventListener('keydown', focusSearch);
    return () => window.removeEventListener('keydown', focusSearch);
  }, [tab]);
  const [modules, setModules] = useState<ToolDescriptor[]>([]);
  const [testingTrans, setTestingTrans] = useState<LocalTranslatorKind | null>(null);
  const [isMaximized, setIsMaximized] = useState(false);
  const lastTitlebarDownRef = useRef<{ time: number; x: number; y: number }>({
    time: 0,
    x: 0,
    y: 0,
  });
  const [modeMenuOpen, setModeMenuOpen] = useState(false);
  const modeMenuRef = useRef<HTMLDivElement | null>(null);
  const [pendingJump, setPendingJump] = useState<{
    tab: NavTab;
    targets: HighlightTarget[];
    seq: number;
  } | null>(null);
  const [highlightedTargets, setHighlightedTargets] = useState<HighlightTarget[]>([]);
  const handledJumpSeqRef = useRef(0);
  const highlightStartTimerRef = useRef<number | null>(null);
  const highlightClearTimerRef = useRef<number | null>(null);
  const [inAppToast, setInAppToast] = useState<{
    kind: 'ok' | 'err';
    message: string;
    visible: boolean;
  } | null>(null);
  const [confirmDeletePkgId, setConfirmDeletePkgId] = useState<string | null>(null);
  const toastFadeTimerRef = useRef<number | null>(null);
  const toastClearTimerRef = useRef<number | null>(null);
  const sliderSaveTimerRef = useRef<number | null>(null);

  const query = toolQuery.trim().toLowerCase();
  const byName = modules.filter((mod) => mod.name.toLowerCase().includes(query));
  const visibleTools = byName.length ? byName : modules.filter(mod =>
    [TOOL_TAGLINES[mod.id], mod.description, mod.id].join(' ').toLowerCase().includes(query)
  );
  const theme: ThemeMode = settings?.theme ?? initialTheme;
  const isLight = theme === 'light';

  const showToast = useCallback((type: 'ok' | 'err', text: string, durationMs?: number) => {
    const msg = text.trim();
    if (!msg) return;
    if (toastFadeTimerRef.current) window.clearTimeout(toastFadeTimerRef.current);
    if (toastClearTimerRef.current) window.clearTimeout(toastClearTimerRef.current);
    setInAppToast({ kind: type, message: msg, visible: true });
    const stay = durationMs ?? (type === 'err' ? 3200 : 2200);
    toastFadeTimerRef.current = window.setTimeout(() => {
      setInAppToast((prev) => (prev ? { ...prev, visible: false } : null));
      toastClearTimerRef.current = window.setTimeout(() => {
        setInAppToast(null);
      }, 220);
    }, stay);
  }, []);

  const refreshDevices = useCallback(async () => {
    try {
      const list = await invoke<AudioDeviceInfo[]>('list_audio_devices');
      setDevices(list);
    } catch (err) {
      showToast('err', String(err));
    }
  }, [showToast]);

  const refreshPackages = useCallback(async () => {
    try {
      const list = await invoke<ModelPackageStatus[]>('get_model_packages');
      setPackages(list);
    } catch {}
  }, []);

  const refreshDirs = useCallback(async () => {
    try {
      const [dirs, mDir] = await Promise.all([
        invoke<[string, string]>('get_media_dirs'),
        invoke<string>('get_models_dir'),
      ]);
      setMediaDirs(dirs);
      setModelsDir(mDir);
    } catch {}
  }, []);

  const cancelHotkeyRecording = useCallback(() => {
    if (!recordingHotkeyRef.current) return;
    setRecordingHotkey(null);
    setHotkeyPreview('');
    invoke('set_hotkeys_suspended', { suspended: false }).catch(() => {});
  }, []);

  const navigateAndHighlight = useCallback(
    (targetTab: NavTab, targets: HighlightTarget[]) => {
      if (highlightStartTimerRef.current) window.clearTimeout(highlightStartTimerRef.current);
      if (highlightClearTimerRef.current) window.clearTimeout(highlightClearTimerRef.current);
      setHighlightedTargets([]);
      if (recordingHotkeyRef.current) cancelHotkeyRecording();
      setTab(targetTab);
      setPendingJump((prev) => ({
        tab: targetTab,
        targets,
        seq: (prev?.seq ?? 0) + 1,
      }));
    },
    [cancelHotkeyRecording],
  );

  useEffect(() => {
    return () => {
      if (highlightStartTimerRef.current) window.clearTimeout(highlightStartTimerRef.current);
      if (highlightClearTimerRef.current) window.clearTimeout(highlightClearTimerRef.current);
      if (sliderSaveTimerRef.current) window.clearTimeout(sliderSaveTimerRef.current);
    };
  }, []);

  useEffect(() => {
    if (!pendingJump || pendingJump.tab !== tab || pendingJump.seq === handledJumpSeqRef.current) {
      return;
    }
    const { targets, seq } = pendingJump;

    let raf2 = 0;
    const raf1 = window.requestAnimationFrame(() => {
      raf2 = window.requestAnimationFrame(() => {
        handledJumpSeqRef.current = seq;
        const first = targets[0];
        if (first) {
          const el = document.querySelector<HTMLElement>(`[data-scroll-target="${first}"]`);
          el?.scrollIntoView({ behavior: 'smooth', block: 'center' });
        }
        highlightStartTimerRef.current = window.setTimeout(() => {
          setHighlightedTargets(targets);
          highlightClearTimerRef.current = window.setTimeout(() => {
            setHighlightedTargets([]);
          }, 1650);
        }, 220);
      });
    });

    return () => {
      window.cancelAnimationFrame(raf1);
      if (raf2) window.cancelAnimationFrame(raf2);
    };
  }, [pendingJump, tab]);

  useEffect(() => {
    if (!modeMenuOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (modeMenuRef.current && !modeMenuRef.current.contains(e.target as Node)) {
        setModeMenuOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setModeMenuOpen(false);
    };
    window.addEventListener('mousedown', onPointerDown);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('mousedown', onPointerDown);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [modeMenuOpen]);

  useEffect(() => {
    const win = getCurrentWindow();
    let active = true;
    const syncMaximized = () => {
      win
        .isMaximized()
        .then((val) => {
          if (active) setIsMaximized(val);
        })
        .catch(() => {});
    };
    syncMaximized();
    let unlistenResize: (() => void) | null = null;
    win
      .onResized(() => syncMaximized())
      .then((fn) => {
        if (active) {
          unlistenResize = fn;
        } else {
          fn();
        }
      })
      .catch(() => {});
    return () => {
      active = false;
      unlistenResize?.();
    };
  }, []);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
    document.documentElement.style.backgroundColor = theme === 'light' ? '#fafaf9' : '#0a0a09';
  }, [theme]);

  useEffect(() => {
    // 阻止单按 Alt（或 Alt+1/2/L 全局热键后残留的 Alt 抬起）触发菜单栏焦点激活
    const suppressAltMenu = (e: KeyboardEvent) => {
      if (e.key === 'Alt') {
        e.preventDefault();
      }
    };
    window.addEventListener('keydown', suppressAltMenu, true);
    window.addEventListener('keyup', suppressAltMenu, true);
    return () => {
      window.removeEventListener('keydown', suppressAltMenu, true);
      window.removeEventListener('keyup', suppressAltMenu, true);
    };
  }, []);

  useEffect(() => {
    let notifiedReady = false;
    const notifyReady = () => {
      if (notifiedReady) return;
      notifiedReady = true;
      window.setTimeout(() => {
        invoke('settings_window_ready').catch(() => {});
      }, 24);
    };
    const readyFallbackTimer = window.setTimeout(notifyReady, 300);

    Promise.allSettled([
      invoke<AppSettings>('get_settings').then(setSettings),
      invoke<ToolDescriptor[]>('list_toolbox_modules').then(setModules),
    ]).finally(() => {
      window.clearTimeout(readyFallbackTimer);
      notifyReady();
    });

    invoke<SubtitleStatusEvent>('get_subtitle_status').then(setStatus).catch(() => {});
    invoke<RecorderStatusEvent>('get_recorder_status').then(setRecorderStatus).catch(() => {});
    refreshDirs();
    refreshPackages();
    refreshDevices();

    const unlisteners: Array<() => void> = [];
    listen<AppSettings>('settings:updated', (e) => {
      setSettings(e.payload);
      refreshDirs();
      refreshPackages();
    }).then((fn) => unlisteners.push(fn));
    listen<SubtitleStatusEvent>('subtitle:status', (e) => {
      setStatus(e.payload);
      if (!e.payload.running) setStarting(false);
    }).then((fn) => unlisteners.push(fn));
    listen<RecorderStatusEvent>('recorder:status', (e) => setRecorderStatus(e.payload)).then((fn) =>
      unlisteners.push(fn),
    );
    listen<DownloadProgressEvent>('model:download-progress', (e) => setProgress(e.payload)).then(
      (fn) => unlisteners.push(fn),
    );
    listen<ToastPayload>('toast:in-app', (e) => {
      const k = e.payload.kind === 'err' ? 'err' : 'ok';
      showToast(k, e.payload.message, e.payload.duration_ms);
    }).then((fn) => unlisteners.push(fn));

    return () => {
      window.clearTimeout(readyFallbackTimer);
      unlisteners.forEach((fn) => fn());
      if (recordingHotkeyRef.current) {
        invoke('set_hotkeys_suspended', { suspended: false }).catch(() => {});
      }
    };
  }, [refreshDevices, refreshDirs, refreshPackages, showToast]);

  const persistSettings = useCallback(
    async (next: AppSettings, restartIfRunning = false): Promise<boolean> => {
      const prev = settings;
      setSettings(next);
      try {
        await invoke('save_settings', { newSettings: next });
        await refreshDirs();
        if (prev && prev.models_dir !== next.models_dir) {
          await refreshPackages();
        }
        if (restartIfRunning && status.running) {
          setStarting(true);
          const s = await invoke<SubtitleStatusEvent>('start_subtitle');
          setStatus(s);
        }
        return true;
      } catch (err) {
        if (prev) setSettings(prev);
        showToast('err', String(err));
        return false;
      } finally {
        setStarting(false);
      }
    },
    [refreshDirs, refreshPackages, settings, showToast, status.running],
  );

  // 快捷键录入监听
  useEffect(() => {
    if (!recordingHotkey || !settings) return;

    const onKeyDown = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();

      if (e.key === 'Escape') {
        cancelHotkeyRecording();
        return;
      }

      const mods: string[] = [];
      if (e.ctrlKey) mods.push('Ctrl');
      if (e.altKey) mods.push('Alt');
      if (e.shiftKey) mods.push('Shift');

      if (isModifierKey(e.key)) {
        setHotkeyPreview(mods.length > 0 ? `${mods.join('+')}+…` : '');
        return;
      }

      const mainKey = mapCodeToShortcutKey(e.code);
      if (!mainKey) {
        showToast('err', '不支持该按键，请使用字母、数字或 F1-F12 组合键');
        return;
      }

      const isFnKey = /^F([1-9]|1[0-2])$/.test(mainKey);
      if (mods.length === 0 && !isFnKey) {
        showToast('err', '请搭配 Ctrl / Alt / Shift 组合键，或单独使用 F1-F12');
        return;
      }

      const combo = mods.length > 0 ? `${mods.join('+')}+${mainKey}` : mainKey;
      const targetField = recordingHotkey;

      setRecordingHotkey(null);
      setHotkeyPreview('');

      const nextHotkeys: HotkeyConfig = {
        ...settings.hotkeys,
        [targetField]: combo,
      };
      persistSettings({ ...settings, hotkeys: nextHotkeys }).then((ok) => {
        if (ok) {
          showToast('ok', `快捷键已更新为 ${combo}`);
        }
      });
    };

    const onKeyUp = (e: KeyboardEvent) => {
      if (!isModifierKey(e.key)) return;
      const mods: string[] = [];
      if (e.ctrlKey) mods.push('Ctrl');
      if (e.altKey) mods.push('Alt');
      if (e.shiftKey) mods.push('Shift');
      setHotkeyPreview(mods.length > 0 ? `${mods.join('+')}+…` : '');
    };

    const onMouseDown = (e: MouseEvent) => {
      const target = e.target as HTMLElement | null;
      if (target?.closest('[data-hotkey-pill]')) return;
      cancelHotkeyRecording();
    };

    const onWindowBlur = () => cancelHotkeyRecording();

    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('keyup', onKeyUp, true);
    window.addEventListener('mousedown', onMouseDown, true);
    window.addEventListener('blur', onWindowBlur);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('keyup', onKeyUp, true);
      window.removeEventListener('mousedown', onMouseDown, true);
      window.removeEventListener('blur', onWindowBlur);
    };
  }, [cancelHotkeyRecording, persistSettings, recordingHotkey, settings, showToast]);

  const handleStartHotkeyRecording = async (field: HotkeyField) => {
    if (recordingHotkey === field) {
      cancelHotkeyRecording();
      return;
    }
    setRecordingHotkey(field);
    setHotkeyPreview('');
    try {
      await invoke('set_hotkeys_suspended', { suspended: true });
    } catch {}
  };

  const handleResetHotkeys = async () => {
    if (!settings) return;
    cancelHotkeyRecording();
    const ok = await persistSettings({ ...settings, hotkeys: { ...DEFAULT_HOTKEYS } });
    if (ok) showToast('ok', '已恢复默认快捷键');
  };

  const persistSettingsDebounced = useCallback(
    (next: AppSettings, delayMs = 150) => {
      setSettings(next);
      if (sliderSaveTimerRef.current) window.clearTimeout(sliderSaveTimerRef.current);
      sliderSaveTimerRef.current = window.setTimeout(() => {
        sliderSaveTimerRef.current = null;
        invoke('save_settings', { newSettings: next }).catch((err) => {
          showToast('err', String(err));
        });
      }, delayMs);
    },
    [showToast],
  );

  const handleSwitchTab = (nextTab: NavTab) => {
    if (recordingHotkey) cancelHotkeyRecording();
    setConfirmDeletePkgId(null);
    setTab(nextTab);
  };

  const handleToggleTheme = () => {
    if (!settings) return;
    const nextTheme: ThemeMode = settings.theme === 'light' ? 'dark' : 'light';
    persistSettings({ ...settings, theme: nextTheme });
  };

  const handleToggleSubtitle = async () => {
    if (starting) return;
    setStarting(true);
    try {
      const next = await invoke<SubtitleStatusEvent>('toggle_subtitle');
      setStatus(next);
    } catch (err) {
      // 若因尚未下载所选轻量模型报错，自动跳转至「模型管理」页方便用户一键下载
      if (String(err).includes('模型管理')) {
        setTab('models');
      }
    } finally {
      setStarting(false);
    }
  };

  const handleTestTranslator = async (
    kind: LocalTranslatorKind,
    overrideApi?: CustomApiConfig,
  ) => {
    if (!settings || testingTrans) return;
    const apiCfg = overrideApi ?? settings.custom_api;
    if (kind === 'custom_api') {
      if (!(apiCfg?.api_base ?? '').trim()) {
        showToast('err', '请先在「设置」页填写接口地址 (Base URL)');
        return;
      }
      if (!(apiCfg?.model ?? '').trim()) {
        showToast('err', '请先在「设置」页填写模型名称 (Model)');
        return;
      }
      if (!(apiCfg?.api_key ?? '').trim()) {
        showToast('err', '请先在「设置」页填写 API Key');
        return;
      }
    }
    setTestingTrans(kind);
    try {
      const res = await invoke<TranslationTestResult>('test_translation_engine', {
        kind,
        customApi: apiCfg,
      });
      showToast('ok', `延迟 ${res.elapsed_ms} ms（${res.provider_label}）· ${res.translated_text}`);
    } catch (err) {
      showToast('err', String(err));
    } finally {
      setTestingTrans(null);
    }
  };

  const handlePickSaveDir = async (kind: 'screenshots' | 'recordings' | 'models') => {
    if (!settings) return;
    try {
      const title =
        kind === 'screenshots'
          ? '选择截图保存目录'
          : kind === 'recordings'
            ? '选择录屏保存目录'
            : '选择本地模型目录';
      const picked = await invoke<string | null>('pick_directory', { title });
      if (!picked) return;
      if (kind === 'screenshots') {
        const ok = await persistSettings({ ...settings, screenshots_dir: picked });
        if (ok) showToast('ok', '截图保存目录已更新');
      } else if (kind === 'recordings') {
        const ok = await persistSettings({ ...settings, recordings_dir: picked });
        if (ok) showToast('ok', '录屏保存目录已更新');
      } else {
        const ok = await persistSettings({ ...settings, models_dir: picked });
        if (ok) showToast('ok', '本地模型目录已更新');
      }
    } catch (err) {
      showToast('err', String(err));
    }
  };

  const handleResetSaveDir = async (kind: 'screenshots' | 'recordings' | 'models') => {
    if (!settings) return;
    if (kind === 'screenshots') {
      const ok = await persistSettings({ ...settings, screenshots_dir: null });
      if (ok) showToast('ok', '已恢复默认截图目录');
    } else if (kind === 'recordings') {
      const ok = await persistSettings({ ...settings, recordings_dir: null });
      if (ok) showToast('ok', '已恢复默认录屏目录');
    } else {
      const ok = await persistSettings({ ...settings, models_dir: null });
      if (ok) showToast('ok', '已恢复默认模型目录');
    }
  };

  const handleDownloadPackage = async (pkgId: string) => {
    if (downloadingId) return;
    setDownloadingId(pkgId);
    setProgress({
      package_id: pkgId,
      stage: '连接中…',
      downloaded_bytes: 0,
      total_bytes: 0,
      percent: 0,
    });
    try {
      const updated = await invoke<ModelPackageStatus[]>('install_model_package', {
        packageId: pkgId,
      });
      setPackages(updated);
      showToast('ok', '模型下载完成');
    } catch (err) {
      showToast('err', String(err));
    } finally {
      setDownloadingId(null);
      setProgress(null);
    }
  };

  const handleDeletePackage = async (pkgId: string) => {
    setConfirmDeletePkgId(null);
    try {
      const updated = await invoke<ModelPackageStatus[]>('delete_model_package', {
        packageId: pkgId,
      });
      setPackages(updated);
      showToast('ok', '模型已删除');
    } catch (err) {
      showToast('err', String(err));
    }
  };

  const handleToggleMaximize = async () => {
    try {
      const win = getCurrentWindow();
      const wasMaximized = await win.isMaximized();
      if (wasMaximized) {
        await win.unmaximize();
      } else {
        await win.maximize();
      }
      const next = await win.isMaximized();
      setIsMaximized(next);
      window.requestAnimationFrame(() => {
        window.dispatchEvent(new Event('resize'));
      });
    } catch {}
  };

  const handleTitlebarMouseDown = (e: React.MouseEvent) => {
    if ((e.target as HTMLElement).closest('button')) return;
    if (e.button !== 0) return;
    const now = Date.now();
    const prev = lastTitlebarDownRef.current;
    const dist = Math.hypot(e.screenX - prev.x, e.screenY - prev.y);
    if (e.detail === 2 || (now - prev.time < 320 && dist <= 6)) {
      lastTitlebarDownRef.current = { time: 0, x: 0, y: 0 };
      e.preventDefault();
      handleToggleMaximize();
      return;
    }
    lastTitlebarDownRef.current = { time: now, x: e.screenX, y: e.screenY };
    getCurrentWindow().startDragging().catch(() => {});
  };

  const getPkg = (id: string) => packages.find((p) => p.id === id);
  const isRecordingActive =
    recorderStatus.state === 'recording' || recorderStatus.state === 'paused';

  const hasCustomHotkeys =
    settings &&
    (settings.hotkeys.toggle_subtitle !== DEFAULT_HOTKEYS.toggle_subtitle ||
      settings.hotkeys.toggle_click_through !== DEFAULT_HOTKEYS.toggle_click_through ||
      settings.hotkeys.screenshot !== DEFAULT_HOTKEYS.screenshot ||
      settings.hotkeys.recorder !== DEFAULT_HOTKEYS.recorder ||
      (settings.hotkeys.dictionary || DEFAULT_HOTKEYS.dictionary) !== DEFAULT_HOTKEYS.dictionary ||
      settings.hotkeys.note !== DEFAULT_HOTKEYS.note ||
      (settings.hotkeys.color_picker || DEFAULT_HOTKEYS.color_picker) !==
        DEFAULT_HOTKEYS.color_picker);

  if (!settings) {
    return <div className="h-full app-surface" />;
  }

  const activeAsrPkgId =
    settings.asr_engine === 'sense_voice' ? 'asr_sense_voice' : 'asr_whisper_turbo';
  const activeAsrReady = packages.length === 0 ? true : Boolean(getPkg(activeAsrPkgId)?.installed);
  const senseVoiceReady = packages.length === 0 ? true : Boolean(getPkg('asr_sense_voice')?.installed);
  const whisperReady = packages.length === 0 ? true : Boolean(getPkg('asr_whisper_turbo')?.installed);
  const qwenReady = packages.length === 0 ? true : Boolean(getPkg('translator_qwen')?.installed);
  const ecdictReady = packages.length === 0 ? true : Boolean(getPkg('dict_ecdict')?.installed);
  const customApiReady = Boolean(
    settings.custom_api?.api_base?.trim() &&
      settings.custom_api?.model?.trim() &&
      settings.custom_api?.api_key?.trim(),
  );

  const runModes: Array<{
    id: RunModeId;
    label: string;
    desc: string;
    asr: LocalAsrKind;
    translator: LocalTranslatorKind;
    recorderPatch?: Partial<RecorderSettingsConfig>;
    icon: React.ComponentType<{ className?: string }>;
    ready: boolean;
    badge: string | null;
  }> = [
    {
      id: 'lightweight',
      label: '轻量模式',
      desc: '低占用省电 · 在线翻译 · 均衡录屏',
      asr: 'sense_voice',
      translator: 'online_free',
      recorderPatch: { mp4_fps: 30, gif_fps: 12 },
      icon: Feather,
      ready: senseVoiceReady,
      badge: !senseVoiceReady ? '待下载' : null,
    },
    {
      id: 'custom_ai',
      label: '自定义 AI 模式',
      desc: '字幕 / 识字 / 词典统一走自定义 AI',
      asr: 'sense_voice',
      translator: 'custom_api',
      icon: Sparkles,
      ready: senseVoiceReady && customApiReady,
      badge: !customApiReady ? '待配置' : !senseVoiceReady ? '待下载' : null,
    },
    {
      id: 'offline',
      label: '纯离线模式',
      desc: '全程断网可用 · 本地模型与离线词库',
      asr: settings.asr_engine,
      translator: 'qwen25_local',
      icon: WifiOff,
      ready: activeAsrReady && qwenReady && ecdictReady,
      badge: !activeAsrReady || !qwenReady || !ecdictReady ? '待下载' : null,
    },
    {
      id: 'performance',
      label: '性能模式',
      desc: 'Whisper 高精度 · 60fps 原画录屏',
      asr: 'whisper_turbo',
      translator: 'online_free',
      recorderPatch: { resolution: 'original', mp4_fps: 60 },
      icon: Gauge,
      ready: whisperReady,
      badge: !whisperReady ? '待下载' : null,
    },
  ];

  const activeModeId: RunModeId =
    settings.translator_engine === 'qwen25_local'
      ? 'offline'
      : settings.translator_engine === 'custom_api'
        ? 'custom_ai'
        : settings.asr_engine === 'whisper_turbo'
          ? 'performance'
          : 'lightweight';
  const activeMode = runModes.find((m) => m.id === activeModeId) ?? runModes[0];
  const ActiveModeIcon = activeMode.icon;

  const handleSelectRunMode = async (modeId: RunModeId) => {
    setModeMenuOpen(false);
    const target = runModes.find((m) => m.id === modeId);
    if (!target) return;

    const nextRecorder: RecorderSettingsConfig = {
      ...DEFAULT_RECORDER,
      ...(settings.recorder ?? {}),
      ...(target.recorderPatch ?? {}),
    };
    const recorderChanged =
      target.recorderPatch != null &&
      (nextRecorder.resolution !== (settings.recorder?.resolution ?? DEFAULT_RECORDER.resolution) ||
        nextRecorder.mp4_fps !== (settings.recorder?.mp4_fps ?? DEFAULT_RECORDER.mp4_fps) ||
        nextRecorder.gif_fps !== (settings.recorder?.gif_fps ?? DEFAULT_RECORDER.gif_fps));

    const alreadyMatched =
      settings.asr_engine === target.asr &&
      settings.translator_engine === target.translator &&
      !recorderChanged;

    if (!alreadyMatched) {
      const ok = await persistSettings(
        {
          ...settings,
          asr_engine: target.asr,
          translator_engine: target.translator,
          recorder: nextRecorder,
        },
        target.ready,
      );
      if (!ok) return;
    }

    if (modeId === 'custom_ai' && !customApiReady) {
      navigateAndHighlight('settings', ['custom_api']);
      showToast('ok', '已切换为自定义 AI 模式，请填写自定义 AI 接口信息');
    } else if (!target.ready) {
      const missingTargets: HighlightTarget[] = [];
      if (modeId === 'lightweight' || modeId === 'custom_ai') {
        if (!senseVoiceReady) missingTargets.push('asr_sense_voice');
      } else if (modeId === 'performance') {
        if (!whisperReady) missingTargets.push('asr_whisper_turbo');
      } else if (modeId === 'offline') {
        if (!qwenReady) missingTargets.push('translator_qwen');
        if (!ecdictReady) missingTargets.push('dict_ecdict');
        if (!activeAsrReady) missingTargets.push(activeAsrPkgId as HighlightTarget);
      }
      navigateAndHighlight('models', missingTargets);
      showToast('ok', `已切换为${target.label}，请先下载所需离线资源`);
    } else if (!alreadyMatched) {
      showToast('ok', `已切换为${target.label}`);
    }
  };

  const renderCustomApiForm = () => {
    const apiCfg: CustomApiConfig = {
      api_base: settings.custom_api?.api_base ?? '',
      api_key: settings.custom_api?.api_key ?? '',
      model: settings.custom_api?.model ?? '',
    };
    const updateApi = (patch: Partial<CustomApiConfig>) =>
      persistSettings({
        ...settings,
        custom_api: { ...apiCfg, ...patch },
      });

    return (
      <div className="space-y-3 cursor-default" onClick={(e) => e.stopPropagation()}>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
          <div className="space-y-1">
            <label className="text-[11px] text-[var(--text-muted)] block">
              接口地址 (Base URL)
            </label>
            <input
              type="text"
              value={apiCfg.api_base}
              onChange={(e) => updateApi({ api_base: e.target.value })}
              placeholder="请输入接口地址"
              className="w-full rounded-lg app-input px-3 py-1.5 text-xs font-mono select-text"
            />
          </div>

          <div className="space-y-1">
            <label className="text-[11px] text-[var(--text-muted)] block">模型名称 (Model)</label>
            <input
              type="text"
              value={apiCfg.model}
              onChange={(e) => updateApi({ model: e.target.value })}
              placeholder="请输入模型名称"
              className="w-full rounded-lg app-input px-3 py-1.5 text-xs font-mono select-text"
            />
          </div>
        </div>

        <div className="space-y-1">
          <label className="text-[11px] text-[var(--text-muted)] block">API Key</label>
          <input
            type="password"
            value={apiCfg.api_key}
            onChange={(e) => updateApi({ api_key: e.target.value })}
            placeholder="请输入 API Key"
            className="w-full rounded-lg app-input px-3 py-1.5 text-xs font-mono select-text"
          />
        </div>
      </div>
    );
  };

  /** 统一的模型卡片渲染（供语音识别 / 文本翻译 / 屏幕识字 / 离线词典分区共用，严格遵循黑白单色设计体系） */
  const renderModelCard = (opts: {
    pkgId: string;
    title: string;
    tags: string[];
    icon: React.ComponentType<{ className?: string }>;
    selectable?: {
      selected: boolean;
      onSelect: () => void;
    };
  }) => {
    const pkg = getPkg(opts.pkgId);
    const installed = pkg?.installed ?? false;
    const isBusy = downloadingId === opts.pkgId;
    const isConfirmingDelete = confirmDeletePkgId === opts.pkgId;
    const Icon = opts.icon;
    const selected = opts.selectable?.selected ?? false;

    const isHighlighted = highlightedTargets.includes(opts.pkgId as HighlightTarget);

    return (
      <div
        key={opts.pkgId}
        data-scroll-target={opts.pkgId}
        role={opts.selectable ? 'button' : undefined}
        tabIndex={opts.selectable ? 0 : undefined}
        onClick={opts.selectable ? opts.selectable.onSelect : undefined}
        onKeyDown={
          opts.selectable
            ? (e) => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault();
                  opts.selectable?.onSelect();
                }
              }
            : undefined
        }
        className={`w-[296px] shrink-0 rounded-xl p-3.5 flex flex-col justify-between gap-3 transition-all ${
          opts.selectable ? 'app-card-interactive cursor-pointer' : 'app-card'
        } ${selected ? 'app-card-selected' : ''} ${isHighlighted ? 'app-attention-flash' : ''}`}
      >
        <div className="flex items-center gap-2.5">
          <div
            className={`w-8 h-8 rounded-lg flex items-center justify-center shrink-0 border transition-colors ${
              selected
                ? 'bg-[var(--ink)] border-[var(--ink)] text-[var(--ink-contrast)]'
                : 'bg-[var(--bg-subtle)] border-[var(--border-card)] text-[var(--text-primary)]'
            }`}
          >
            <Icon className="w-4 h-4" />
          </div>

          <div className="min-w-0 flex-1">
            <div className="flex items-center justify-between gap-1.5">
              <div className="flex items-center gap-1.5 min-w-0">
                <span className="text-[13px] font-semibold text-[var(--text-primary)] truncate">
                  {opts.title}
                </span>
                {selected && (
                  <span className="text-[10px] font-medium px-1.5 py-0.5 rounded-full shrink-0 bg-[var(--ink-soft)] text-[var(--ink)]">
                    使用中
                  </span>
                )}
              </div>

              <div
                className="shrink-0 flex items-center gap-1"
                onClick={(e) => e.stopPropagation()}
              >
                {installed ? (
                  isConfirmingDelete ? (
                    <>
                      <button
                        type="button"
                        disabled={Boolean(downloadingId)}
                        onClick={() => handleDeletePackage(opts.pkgId)}
                        className="px-2 py-1 rounded-lg text-[11px] font-medium border border-[var(--danger-border)] bg-[var(--danger-soft)] text-[var(--danger)] hover:opacity-90 cursor-pointer disabled:opacity-40 transition"
                      >
                        确认删除
                      </button>
                      <button
                        type="button"
                        onClick={() => setConfirmDeletePkgId(null)}
                        className="px-1.5 py-1 rounded-lg text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)] cursor-pointer transition"
                      >
                        取消
                      </button>
                    </>
                  ) : (
                    <>
                      <span className="inline-flex items-center gap-1 text-xs font-medium px-1 text-[var(--text-secondary)]">
                        <CheckCircle2 className="w-3.5 h-3.5 text-[var(--text-primary)]" />
                        已安装
                      </span>
                      <button
                        type="button"
                        disabled={Boolean(downloadingId)}
                        onClick={() => setConfirmDeletePkgId(opts.pkgId)}
                        aria-label={`删除 ${opts.title}`}
                        className="p-1.5 rounded-lg text-[var(--text-muted)] hover:text-[var(--danger)] hover:bg-[var(--danger-soft)] cursor-pointer disabled:opacity-40 transition"
                        title="删除模型"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    </>
                  )
                ) : (
                  <button
                    type="button"
                    disabled={Boolean(downloadingId)}
                    onClick={() => handleDownloadPackage(opts.pkgId)}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-medium app-btn-subtle disabled:opacity-50 cursor-pointer"
                  >
                    {isBusy ? (
                      <Loader2 className="w-3.5 h-3.5 animate-spin" />
                    ) : (
                      <Download className="w-3.5 h-3.5" />
                    )}
                    {isBusy ? '下载中' : '下载'}
                  </button>
                )}
              </div>
            </div>

            <div className="mt-1 flex items-center gap-1.5 text-xs text-[var(--text-secondary)] whitespace-nowrap overflow-hidden tabular-nums">
              {opts.tags.map((tag, idx) => (
                <span key={tag} className="inline-flex items-center gap-1.5 shrink-0">
                  {idx > 0 && <span className="text-[var(--text-muted)]">·</span>}
                  <span>{tag}</span>
                </span>
              ))}
            </div>
          </div>
        </div>

        {isBusy && progress && (
          <div className="space-y-1.5 pt-1 border-t border-[var(--border-hairline)]">
            <div className="flex justify-between text-xs text-[var(--text-secondary)]">
              <span className="truncate pr-2">{progress.stage}</span>
              <span className="font-mono tabular-nums shrink-0">{progress.percent.toFixed(0)}%</span>
            </div>
            <div className="h-1.5 w-full rounded-full bg-[var(--bg-subtle)] overflow-hidden">
              <div
                className="h-full bg-[var(--ink)] transition-all duration-150"
                style={{ width: `${Math.max(3, progress.percent)}%` }}
              />
            </div>
          </div>
        )}
      </div>
    );
  };

  return (
    <div
      data-theme={theme}
      className="relative h-full flex app-surface select-none transition-colors duration-200 overflow-hidden"
    >
      {/* 软件窗口内部居中轻量消息提醒条（始终跟随主窗口所在区域、支持正常截图） */}
      {inAppToast && (
        <div className="pointer-events-none absolute top-12 left-[184px] right-0 z-50 flex justify-center px-6">
          <div
            role={inAppToast.kind === 'err' ? 'alert' : 'status'}
            className={`max-w-[520px] inline-flex items-center gap-2 px-3.5 py-2 rounded-xl border backdrop-blur-xl transition-all duration-150 shadow-[0_8px_24px_rgba(0,0,0,0.14)] ${
              inAppToast.visible
                ? 'opacity-100 translate-y-0 scale-100'
                : 'opacity-0 -translate-y-1.5 scale-95'
            } ${
              inAppToast.kind === 'err'
                ? 'bg-[var(--bg-elevated)] border-[var(--danger-border)] text-[var(--text-primary)]'
                : 'bg-[var(--bg-elevated)] border-[var(--border-card)] text-[var(--text-primary)]'
            }`}
          >
            {inAppToast.kind === 'err' ? (
              <AlertCircle className="w-4 h-4 text-[var(--danger)] shrink-0" />
            ) : (
              <CheckCircle2 className="w-4 h-4 text-[var(--text-primary)] shrink-0" />
            )}
            <span className="text-xs font-medium leading-snug line-clamp-2 break-words">
              {inAppToast.message}
            </span>
          </div>
        </div>
      )}

      {/* 左侧一体化导航栏（浅色柔和灰底 / 深色炭黑层级） */}
      <aside className="w-[184px] shrink-0 p-3.5 flex flex-col app-sidebar transition-colors duration-200">
        <div
          onMouseDown={handleTitlebarMouseDown}
          className="flex items-center gap-2.5 px-2 pt-0.5 pb-4"
        >
          <img
            src={isLight ? logo24 : logo24Dark}
            srcSet={`${isLight ? logo24 : logo24Dark} 1x, ${isLight ? logo48 : logo48Dark} 2x, ${
              isLight ? logo96 : logo96Dark
            } 3x`}
            alt="LiteKit"
            width={24}
            height={24}
            draggable={false}
            className="w-6 h-6 shrink-0 block"
          />
          <span className="text-[14px] font-semibold tracking-tight text-[var(--text-primary)]">
            LiteKit
          </span>
        </div>

        <nav className="flex flex-col gap-1 flex-1">
          {NAV_ITEMS.map((item) => {
            const Icon = item.icon;
            const active = tab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => handleSwitchTab(item.id)}
                className={`w-full flex items-center justify-between px-3 py-2 rounded-xl text-[13px] transition-all duration-150 cursor-pointer ${
                  active
                    ? 'app-nav-active text-[var(--text-primary)] font-semibold'
                    : 'font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]'
                }`}
              >
                <span className="flex items-center gap-2.5">
                  {item.glyph ? (
                    <span
                      className={`nav-glyph ${item.glyph} w-4 h-4 transition-colors ${
                        active ? 'text-[var(--text-primary)]' : 'text-[var(--text-muted)]'
                      }`}
                    />
                  ) : Icon ? (
                    <Icon
                      className={`w-4 h-4 shrink-0 transition-colors ${
                        active ? 'text-[var(--text-primary)]' : 'text-[var(--text-muted)]'
                      }`}
                    />
                  ) : null}
                  {item.label}
                </span>
              </button>
            );
          })}
        </nav>

        <div ref={modeMenuRef} className="relative mt-auto">
          {modeMenuOpen && (
            <div
              className="absolute bottom-full left-0 mb-2 w-[252px] rounded-2xl border p-1.5 z-40 bg-[var(--bg-elevated)] border-[var(--border-card)] shadow-[0_12px_32px_rgba(0,0,0,0.16)] transition-all"
            >
              <div className="px-2.5 pt-1 pb-1.5 text-[11px] font-semibold text-[var(--text-muted)]">
                全局运行模式
              </div>
              <div className="space-y-0.5">
                {runModes.map((mode) => {
                  const Icon = mode.icon;
                  const isActive = mode.id === activeMode.id;
                  return (
                    <button
                      key={mode.id}
                      type="button"
                      onClick={() => handleSelectRunMode(mode.id)}
                      className={`w-full px-2.5 py-2 rounded-xl text-left flex items-start gap-2.5 transition cursor-pointer ${
                        isActive
                          ? 'bg-[var(--ink-soft)] text-[var(--text-primary)]'
                          : 'text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]'
                      }`}
                    >
                      <Icon
                        className={`w-3.5 h-3.5 mt-0.5 shrink-0 ${
                          isActive ? 'text-[var(--ink)]' : 'text-[var(--text-muted)]'
                        }`}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center justify-between gap-1.5">
                          <span className="text-xs font-medium text-[var(--text-primary)] truncate">
                            {mode.label}
                          </span>
                          <span className="shrink-0 flex items-center gap-1">
                            {mode.badge && (
                              <span className="text-[10px] px-1.5 py-0.5 rounded-md font-medium bg-[var(--ink-soft)] text-[var(--text-secondary)]">
                                {mode.badge}
                              </span>
                            )}
                            {isActive && <Check className="w-3.5 h-3.5 text-[var(--ink)]" />}
                          </span>
                        </div>
                        <div
                          title={mode.desc}
                          className="text-[11px] text-[var(--text-muted)] truncate mt-0.5"
                        >
                          {mode.desc}
                        </div>
                      </div>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          <button
            type="button"
            onClick={() => setModeMenuOpen((v) => !v)}
            title="点击切换运行模式"
            className={`w-full px-3 py-2 rounded-xl flex items-center justify-between gap-2 text-xs border transition cursor-pointer ${
              modeMenuOpen
                ? 'bg-[var(--bg-elevated)] border-[var(--ink-border)] text-[var(--text-primary)] shadow-xs'
                : 'bg-[var(--bg-card)] border-[var(--border-card)] text-[var(--text-secondary)] hover:bg-[var(--bg-subtle)]'
            }`}
          >
            <span className="flex items-center gap-2 min-w-0">
              <ActiveModeIcon
                className={`w-3.5 h-3.5 shrink-0 ${
                  activeMode.ready ? 'text-[var(--text-primary)]' : 'text-[var(--text-muted)]'
                }`}
              />
              <span className="truncate font-medium">{activeMode.label}</span>
              {!activeMode.ready && (
                <span className="w-1.5 h-1.5 rounded-full border border-[var(--text-muted)] shrink-0" />
              )}
            </span>
            <ChevronsUpDown className="w-3.5 h-3.5 shrink-0 text-[var(--text-muted)]" />
          </button>
        </div>
      </aside>

      {/* 右侧主画布（无割裂顶栏 + 流畅内容区） */}
      <div className="flex-1 min-w-0 flex flex-col app-canvas transition-colors duration-200">
        <header
          onMouseDown={handleTitlebarMouseDown}
          className="shrink-0 h-11 px-6 flex items-center justify-between"
        >
          <div className="flex items-center gap-2 min-w-0">
            {status.running && (
              <button
                type="button"
                onClick={handleToggleSubtitle}
                title="点击停止实时字幕"
                className="inline-flex items-center gap-1.5 text-xs px-2.5 py-1 rounded-full cursor-pointer transition app-live-chip"
              >
                <span className="w-1.5 h-1.5 rounded-full app-live-dot animate-pulse" />
                字幕运行中
              </button>
            )}

            {isRecordingActive && (
              <button
                type="button"
                onClick={() => invoke('stop_screen_recording').catch(() => {})}
                title="点击停止录屏"
                className="inline-flex items-center gap-1.5 text-xs px-2.5 py-1 rounded-full cursor-pointer transition font-mono tabular-nums app-live-chip"
              >
                <span className="w-1.5 h-1.5 rounded-full app-live-dot animate-pulse" />
                {formatTimer(recorderStatus.elapsed_sec)}
              </button>
            )}
          </div>

          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => invoke('open_dock_mode').catch((err) => showToast('err', String(err)))}
              className="group inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle-hover)] transition-all duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:scale-[1.03] active:scale-[0.94] active:duration-75 cursor-pointer"
              title="收起为悬浮迷你工具栏"
            >
              <span className="nav-glyph nav-glyph--panel w-3.5 h-3.5 transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] group-hover:scale-110 group-hover:-translate-y-[0.5px] group-active:scale-90" />
              <span>迷你栏</span>
            </button>

            <button
              type="button"
              onClick={handleToggleTheme}
              className="group p-1.5 rounded-lg text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle-hover)] transition-all duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:scale-110 active:scale-90 active:duration-75 cursor-pointer"
              title={isLight ? '切换至夜间模式' : '切换至日间模式'}
            >
              {isLight ? (
                <Moon
                  key="moon"
                  className="w-3.5 h-3.5 theme-icon-swap transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] group-hover:-rotate-12"
                />
              ) : (
                <Sun
                  key="sun"
                  className="w-3.5 h-3.5 theme-icon-swap transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] group-hover:rotate-45"
                />
              )}
            </button>

            <div className="w-px h-3.5 mx-1 bg-[var(--border-hairline)]" />

            <button
              type="button"
              onClick={() => getCurrentWindow().minimize().catch(() => {})}
              className="p-1.5 rounded-lg text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)] transition cursor-pointer"
              title="最小化"
            >
              <Minus className="w-3.5 h-3.5" />
            </button>

            <button
              type="button"
              onClick={handleToggleMaximize}
              className="p-1.5 rounded-lg text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)] transition cursor-pointer"
              title={isMaximized ? '窗口化还原' : '全屏最大化'}
            >
              {isMaximized ? (
                <Minimize2 className="w-3.5 h-3.5" />
              ) : (
                <Maximize2 className="w-3.5 h-3.5" />
              )}
            </button>

            <button
              type="button"
              onClick={() => getCurrentWindow().close().catch(() => {})}
              className="p-1.5 rounded-lg text-[var(--text-secondary)] hover:text-[var(--ink-contrast)] hover:bg-[var(--ink)] transition cursor-pointer"
              title={settings.close_action === 'exit' ? '退出 LiteKit' : '最小化至系统托盘'}
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        </header>

        <main className="flex-1 min-w-0 overflow-y-auto px-6 pt-1 pb-6 space-y-6">
          {/* TAB 1: 工具箱（默认主页） */}
          {tab === 'toolbox' && (
            <div className="toolbox-home space-y-5 w-full">
              <div className="flex items-center justify-between gap-4">
                <h1 className="text-[20px] font-semibold tracking-tight text-[var(--text-primary)]">
                  工具箱
                </h1>
                <label className="flex items-center gap-2 rounded-lg border border-[var(--border-input)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[var(--text-secondary)] transition focus-within:border-[var(--ink)] focus-within:ring-2 focus-within:ring-[var(--ink-soft)]">
                  <Search size={14} className="shrink-0 text-[var(--text-muted)]" />
                  <input
                    type="text"
                    ref={searchRef}
                    value={toolQuery}
                    placeholder="搜索工具"
                    aria-label="搜索工具"
                    onChange={(event) => setToolQuery(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === 'Escape') setToolQuery('');
                      if (
                        event.key === 'Enter' &&
                        visibleTools.length === 1 &&
                        !event.nativeEvent.isComposing
                      ) {
                        event.currentTarget
                          .closest('.toolbox-home')
                          ?.querySelector<HTMLButtonElement>('.tile')
                          ?.click();
                      }
                    }}
                    className="w-28 text-[12px] text-[var(--text-primary)] placeholder:text-[var(--text-muted)] bg-transparent focus-visible:outline-none outline-none"
                  />
                  {toolQuery ? (
                    <button
                      type="button"
                      onClick={() => {
                        setToolQuery('');
                        searchRef.current?.focus();
                      }}
                      aria-label="清空搜索"
                      title="清空搜索 (Esc)"
                      className="p-0.5 rounded text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)] cursor-pointer transition"
                    >
                      <X size={12} />
                    </button>
                  ) : (
                    <kbd className="app-kbd rounded px-1.5 py-0.5 text-[10px] font-mono text-[var(--text-secondary)]">
                      Ctrl+K
                    </kbd>
                  )}
                </label>
              </div>
              {toolQuery && !visibleTools.length && (
                <div className="rounded-xl app-card py-12 px-4 flex flex-col items-center justify-center gap-2.5 text-center">
                  <div className="w-9 h-9 rounded-lg bg-[var(--bg-subtle)] border border-[var(--border-card)] flex items-center justify-center text-[var(--text-muted)]">
                    <Search size={16} />
                  </div>
                  <p className="text-[13px] text-[var(--text-secondary)]">
                    没有找到与「{toolQuery.trim()}」匹配的工具
                  </p>
                  <button
                    type="button"
                    onClick={() => {
                      setToolQuery('');
                      searchRef.current?.focus();
                    }}
                    className="px-3 py-1 rounded-lg text-xs font-medium app-btn-subtle cursor-pointer"
                  >
                    清空搜索
                  </button>
                </div>
              )}
              <div className="tool-grid">
                {visibleTools.map((mod) => {
                  const Icon = toolIcons[mod.id] ?? Settings;
                  const isSubCard = mod.id === 'realtime-subtitle';
                  const isRecCard = mod.id === 'lightweight-recorder';
                  const isDictCard = mod.id === 'dictionary';
                  const isNoteCard = mod.id === 'sticky-notes';
                  const runningHere =
                    (isSubCard && status.running) || (isRecCard && isRecordingActive);

                  const hotkey =
                    mod.id === 'realtime-subtitle'
                      ? settings.hotkeys.toggle_subtitle
                      : mod.id === 'screenshot-annotate'
                        ? settings.hotkeys.screenshot || 'Alt+1'
                        : mod.id === 'lightweight-recorder'
                          ? settings.hotkeys.recorder || 'Alt+5'
                          : mod.id === 'color-picker'
                            ? settings.hotkeys.color_picker || 'Alt+6'
                            : isDictCard
                              ? settings.hotkeys.dictionary || 'Alt+3'
                              : isNoteCard
                                ? settings.hotkeys.note
                                : mod.default_hotkey;

                  const onLaunch = () => {
                    if (isSubCard) {
                      handleToggleSubtitle();
                    } else if (mod.id === 'screenshot-annotate') {
                      invoke('start_screenshot', { hideSettings: true }).catch((err) =>
                        showToast('err', String(err)),
                      );
                    } else if (isRecCard) {
                      if (isRecordingActive) {
                        invoke('stop_screen_recording').catch((err) =>
                          showToast('err', String(err)),
                        );
                      } else {
                        invoke('start_recorder_selector', { hideSettings: true }).catch((err) =>
                          showToast('err', String(err)),
                        );
                      }
                    } else if (isDictCard) {
                      invoke('open_dict_window_cmd', { initialQuery: null }).catch((err) =>
                        showToast('err', String(err)),
                      );
                    } else if (isNoteCard) {
                      invoke('note_create').catch((err) => showToast('err', String(err)));
                    } else if (mod.id === 'color-picker') {
                      invoke('start_color_picker', { hideSettings: true }).catch((err) =>
                        showToast('err', String(err)),
                      );
                    } else if (mod.id === 'file-transfer') {
                      invoke('open_transfer_window').catch((err) => showToast('err', String(err)));
                    }
                  };

                  return (
                    <button
                      key={mod.id}
                      type="button"
                      disabled={isSubCard && starting}
                      onClick={onLaunch}
                      className="tile"
                      aria-pressed={isSubCard || isRecCard ? runningHere : undefined}
                      title={TOOL_TAGLINES[mod.id] || mod.description}
                    >
                      <span className="top">
                        {isSubCard && starting ? <Loader2 size={20} className="animate-spin" /> : <Icon size={20} strokeWidth={1.75} />}
                        {hotkey && <kbd className="app-kbd">{hotkey}</kbd>}
                      </span>
                      <span className="art" aria-hidden="true">
                        <ToolArt id={mod.id} elapsed={isRecCard && runningHere ? formatTimer(recorderStatus.elapsed_sec) : undefined} />
                      </span>
                      <span className="name">
                        {mod.name}
                        {runningHere && <span className="flex items-center gap-1 text-xs"><Square size={9} fill="currentColor" />停止</span>}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {/* TAB 2: 模型管理 */}
          {tab === 'models' && (
            <div className="space-y-6 w-full pb-4">
              <div className="flex items-center justify-between">
                <h1 className="text-[20px] font-semibold tracking-tight text-[var(--text-primary)]">
                  模型管理
                </h1>
                <button
                  type="button"
                  onClick={refreshPackages}
                  aria-label="刷新本地模型状态"
                  className="p-2 rounded-lg text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)] cursor-pointer transition"
                  title="刷新本地模型状态"
                >
                  <RefreshCw className="w-4 h-4" />
                </button>
              </div>

              {/* 分区 1：语音识别 */}
              <section className="space-y-2.5">
                <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                  语音识别
                </h2>
                <FlipFlow className="flex flex-wrap gap-3">
                  {renderModelCard({
                    pkgId: 'asr_sense_voice',
                    title: 'SenseVoice',
                    tags: ['中/英/日/韩/粤', '230 MB', 'CPU'],
                    icon: Zap,
                    selectable: {
                      selected: settings.asr_engine === 'sense_voice',
                      onSelect: () => {
                        if (settings.asr_engine !== 'sense_voice') {
                          persistSettings({ ...settings, asr_engine: 'sense_voice' }, true).then(
                            (ok) => {
                              if (ok) showToast('ok', '已切换为 SenseVoice');
                            },
                          );
                        }
                      },
                    },
                  })}

                  {renderModelCard({
                    pkgId: 'asr_whisper_turbo',
                    title: 'Whisper Turbo',
                    tags: [
                      '99 语种',
                      packages.find((p) => p.id === 'asr_whisper_turbo')?.size_label ?? '1.3 GB',
                      'CUDA / CPU',
                    ],
                    icon: AudioLines,
                    selectable: {
                      selected: settings.asr_engine === 'whisper_turbo',
                      onSelect: () => {
                        if (settings.asr_engine !== 'whisper_turbo') {
                          persistSettings({ ...settings, asr_engine: 'whisper_turbo' }, true).then(
                            (ok) => {
                              if (ok) showToast('ok', '已切换为 Whisper Turbo');
                            },
                          );
                        }
                      },
                    },
                  })}
                </FlipFlow>
              </section>

              {/* 分区 2：文本翻译 */}
              <section className="space-y-2.5">
                <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                  文本翻译
                </h2>
                <FlipFlow className="flex flex-wrap gap-3">
                  {/* 选项 1：免 Key 在线翻译 */}
                  <div
                    role="button"
                    tabIndex={0}
                    onClick={() => {
                      if (settings.translator_engine !== 'online_free') {
                        persistSettings(
                          { ...settings, translator_engine: 'online_free' },
                          true,
                        ).then((ok) => {
                          if (ok) showToast('ok', '已切换为在线翻译');
                        });
                      }
                    }}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter' || e.key === ' ') {
                        e.preventDefault();
                        if (settings.translator_engine !== 'online_free') {
                          persistSettings(
                            { ...settings, translator_engine: 'online_free' },
                            true,
                          ).then((ok) => {
                            if (ok) showToast('ok', '已切换为在线翻译');
                          });
                        }
                      }
                    }}
                    className={`w-[296px] shrink-0 rounded-xl p-3.5 flex items-center gap-2.5 app-card-interactive cursor-pointer transition-all ${
                      settings.translator_engine === 'online_free' ? 'app-card-selected' : ''
                    }`}
                  >
                    <div
                      className={`w-8 h-8 rounded-lg flex items-center justify-center shrink-0 border transition-colors ${
                        settings.translator_engine === 'online_free'
                          ? 'bg-[var(--ink)] border-[var(--ink)] text-[var(--ink-contrast)]'
                          : 'bg-[var(--bg-subtle)] border-[var(--border-card)] text-[var(--text-primary)]'
                      }`}
                    >
                      <Globe className="w-4 h-4" />
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center justify-between gap-1.5">
                        <div className="flex items-center gap-1.5 min-w-0">
                          <span className="text-[13px] font-semibold text-[var(--text-primary)] truncate">
                            在线翻译
                          </span>
                          {settings.translator_engine === 'online_free' && (
                            <span className="text-[10px] font-medium px-1.5 py-0.5 rounded-full shrink-0 bg-[var(--ink-soft)] text-[var(--ink)]">
                              使用中
                            </span>
                          )}
                        </div>
                        <div
                          className="shrink-0 flex items-center gap-1"
                          onClick={(e) => e.stopPropagation()}
                        >
                          <button
                            type="button"
                            disabled={Boolean(testingTrans)}
                            onClick={() => handleTestTranslator('online_free')}
                            className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium app-btn-subtle disabled:opacity-50 cursor-pointer"
                          >
                            {testingTrans === 'online_free' && (
                              <Loader2 className="w-3.5 h-3.5 animate-spin" />
                            )}
                            测速
                          </button>
                        </div>
                      </div>
                      <div className="mt-1 flex items-center gap-1.5 text-xs text-[var(--text-secondary)] whitespace-nowrap overflow-hidden">
                        <span>免 Key</span>
                        <span className="text-[var(--text-muted)]">·</span>
                        <span>多源自动切换</span>
                      </div>
                    </div>
                  </div>

                  {/* 选项 2：自定义 AI 接口 */}
                  <div
                    role="button"
                    tabIndex={0}
                    onClick={() => {
                      if (settings.translator_engine !== 'custom_api') {
                        persistSettings(
                          {
                            ...settings,
                            translator_engine: 'custom_api',
                            custom_api: settings.custom_api ?? {
                              api_base: '',
                              api_key: '',
                              model: '',
                            },
                          },
                          true,
                        ).then((ok) => {
                          if (ok) showToast('ok', '已切换为自定义 AI 接口');
                        });
                      }
                    }}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter' || e.key === ' ') {
                        e.preventDefault();
                        if (settings.translator_engine !== 'custom_api') {
                          persistSettings(
                            {
                              ...settings,
                              translator_engine: 'custom_api',
                              custom_api: settings.custom_api ?? {
                                api_base: '',
                                api_key: '',
                                model: '',
                              },
                            },
                            true,
                          ).then((ok) => {
                            if (ok) showToast('ok', '已切换为自定义 AI 接口');
                          });
                        }
                      }
                    }}
                    className={`w-[296px] shrink-0 rounded-xl p-3.5 flex items-center gap-2.5 app-card-interactive cursor-pointer transition-all ${
                      settings.translator_engine === 'custom_api' ? 'app-card-selected' : ''
                    }`}
                  >
                    <div
                      className={`w-8 h-8 rounded-lg flex items-center justify-center shrink-0 border transition-colors ${
                        settings.translator_engine === 'custom_api'
                          ? 'bg-[var(--ink)] border-[var(--ink)] text-[var(--ink-contrast)]'
                          : 'bg-[var(--bg-subtle)] border-[var(--border-card)] text-[var(--text-primary)]'
                      }`}
                    >
                      <Sparkles className="w-4 h-4" />
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center justify-between gap-1.5">
                        <div className="flex items-center gap-1.5 min-w-0">
                          <span className="text-[13px] font-semibold text-[var(--text-primary)] truncate">
                            自定义 AI 接口
                          </span>
                          {settings.translator_engine === 'custom_api' && (
                            <span className="text-[10px] font-medium px-1.5 py-0.5 rounded-full shrink-0 bg-[var(--ink-soft)] text-[var(--ink)]">
                              使用中
                            </span>
                          )}
                        </div>
                        <div
                          className="shrink-0 flex items-center gap-1"
                          onClick={(e) => e.stopPropagation()}
                        >
                          <button
                            type="button"
                            disabled={Boolean(testingTrans)}
                            onClick={() => handleTestTranslator('custom_api')}
                            className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium app-btn-subtle disabled:opacity-50 cursor-pointer"
                          >
                            {testingTrans === 'custom_api' && (
                              <Loader2 className="w-3.5 h-3.5 animate-spin" />
                            )}
                            测试连接
                          </button>
                        </div>
                      </div>
                      <div className="mt-1 flex items-center gap-1.5 text-xs text-[var(--text-secondary)] whitespace-nowrap overflow-hidden">
                        <span>OpenAI 兼容</span>
                        <span className="text-[var(--text-muted)]">·</span>
                        <span>自定义模型与密钥</span>
                      </div>
                    </div>
                  </div>

                  {/* 选项 3：Qwen2.5-1.5B 本地模型 */}
                  {renderModelCard({
                    pkgId: 'translator_qwen',
                    title: 'Qwen2.5-1.5B',
                    tags: ['多语种离线', '1.06 GB', '本地模型'],
                    icon: Cpu,
                    selectable: {
                      selected: settings.translator_engine === 'qwen25_local',
                      onSelect: () => {
                        if (settings.translator_engine !== 'qwen25_local') {
                          persistSettings(
                            { ...settings, translator_engine: 'qwen25_local' },
                            true,
                          ).then((ok) => {
                            if (ok) showToast('ok', '已切换为 Qwen2.5-1.5B');
                          });
                        }
                      },
                    },
                  })}
                </FlipFlow>
              </section>

              {/* 分区 3：屏幕识字 */}
              <section className="space-y-2.5">
                <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                  屏幕识字
                </h2>
                <FlipFlow className="flex flex-wrap gap-3">
                  {renderModelCard({
                    pkgId: 'ocr_ppocr',
                    title: 'PP-OCRv4',
                    tags: ['中英文字', '硬字幕追踪', '15 MB'],
                    icon: ScanText,
                  })}
                </FlipFlow>
              </section>

              {/* 分区 4：离线词典 */}
              <section className="space-y-2.5">
                <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                  离线词典
                </h2>
                <FlipFlow className="flex flex-wrap gap-3">
                  {renderModelCard({
                    pkgId: 'dict_ecdict',
                    title: 'ECDICT 全量词库',
                    tags: ['77 万英汉词条', '音标考纲词态', '80 MB'],
                    icon: BookOpen,
                  })}
                </FlipFlow>
              </section>
            </div>
          )}

          {/* TAB 3: 统一设置中心 */}
          {tab === 'settings' && (
            <div className="space-y-5 w-full pb-4">
              <div className="flex items-center justify-between">
                <h1 className="text-[20px] font-semibold tracking-tight text-[var(--text-primary)]">
                  设置
                </h1>
              </div>

              <div className="grid grid-cols-1 min-[980px]:grid-cols-2 gap-5 items-start">
                {/* 左列：外观 / 常规 / 文件路径 / 快捷键 */}
                <div className="space-y-5 min-w-0">
                  {/* 1. 外观主题 */}
                  <section className="w-full space-y-2.5">
                    <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                      外观主题
                    </h2>
                    <div className="grid grid-cols-2 gap-3">
                      <button
                        type="button"
                        onClick={() => persistSettings({ ...settings, theme: 'light' })}
                        className={`rounded-xl p-3.5 text-left cursor-pointer app-card-interactive flex items-center justify-between gap-3 ${
                          isLight ? '!border-[var(--ink)] !bg-[var(--bg-card)]' : ''
                        }`}
                      >
                        <div className="flex items-center gap-3 min-w-0">
                          <div className="w-8 h-8 rounded-lg bg-white border border-[var(--border-card)] shadow-xs flex items-center justify-center text-[#141413] shrink-0">
                            <Sun className="w-4 h-4" />
                          </div>
                          <div className="min-w-0">
                            <div className="text-[13px] font-semibold text-[var(--text-primary)]">
                              日间模式
                            </div>
                            <div className="text-xs text-[var(--text-muted)] truncate">
                              纯净白色主调
                            </div>
                          </div>
                        </div>
                        {isLight && <CheckCircle2 className="w-4 h-4 text-[var(--ink)] shrink-0" />}
                      </button>

                      <button
                        type="button"
                        onClick={() => persistSettings({ ...settings, theme: 'dark' })}
                        className={`rounded-xl p-3.5 text-left cursor-pointer app-card-interactive flex items-center justify-between gap-3 ${
                          !isLight ? '!border-[var(--ink)] !bg-[var(--bg-card)]' : ''
                        }`}
                      >
                        <div className="flex items-center gap-3 min-w-0">
                          <div className="w-8 h-8 rounded-lg bg-[#0b0c0f] border border-white/15 flex items-center justify-center text-[#f2f2ef] shrink-0">
                            <Moon className="w-4 h-4" />
                          </div>
                          <div className="min-w-0">
                            <div className="text-[13px] font-semibold text-[var(--text-primary)]">
                              夜间模式
                            </div>
                            <div className="text-xs text-[var(--text-muted)] truncate">
                              深邃黑色主调
                            </div>
                          </div>
                        </div>
                        {!isLight && (
                          <CheckCircle2 className="w-4 h-4 text-[var(--ink)] shrink-0" />
                        )}
                      </button>
                    </div>
                  </section>

                  {/* 2. 常规设置（开机自启动 / 关闭窗口行为） */}
                  <section className="w-full space-y-2.5">
                    <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                      常规设置
                    </h2>
                    <div className="rounded-xl app-card divide-y divide-[var(--border-hairline)] overflow-hidden">
                      <div className="px-4 py-3.5 flex items-center justify-between gap-4">
                        <div>
                          <div className="text-[13px] font-medium text-[var(--text-primary)]">
                            开机自启动
                          </div>
                          <div className="text-xs text-[var(--text-muted)] mt-0.5">
                            登录 Windows 后自动静默启动至系统托盘
                          </div>
                        </div>
                        <ToggleSwitch
                          checked={Boolean(settings.auto_start)}
                          onChange={(val) =>
                            persistSettings({ ...settings, auto_start: val }).then((ok) => {
                              if (ok) showToast('ok', val ? '已开启开机自启动' : '已关闭开机自启动');
                            })
                          }
                        />
                      </div>

                      <div className="px-4 py-3.5 flex items-center justify-between gap-4">
                        <div>
                          <div className="text-[13px] font-medium text-[var(--text-primary)]">
                            关闭窗口时
                          </div>
                          <div className="text-xs text-[var(--text-muted)] mt-0.5">
                            选择点击主界面右上角关闭按钮时的行为
                          </div>
                        </div>
                        <ThemedSelect<CloseAction>
                          value={settings.close_action ?? 'minimize_to_tray'}
                          isLight={isLight}
                          className="shrink-0 min-w-[144px]"
                          onChange={(val) =>
                            persistSettings({
                              ...settings,
                              close_action: val,
                            })
                          }
                          options={[
                            { value: 'minimize_to_tray', label: '最小化到系统托盘' },
                            { value: 'exit', label: '直接退出程序' },
                          ]}
                        />
                      </div>
                    </div>
                  </section>

                  {/* 3. 文件保存位置（截图 / 录屏 / 本地模型完全统一功能栏） */}
                  <section className="w-full space-y-2.5">
                    <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                      文件保存位置
                    </h2>
                    <div className="rounded-xl app-card divide-y divide-[var(--border-hairline)] overflow-hidden">
                      {(
                        [
                          {
                            kind: 'screenshots',
                            label: '截图保存目录',
                            path: mediaDirs ? mediaDirs[0] : '加载中…',
                            isCustom: Boolean(settings.screenshots_dir),
                          },
                          {
                            kind: 'recordings',
                            label: '录屏保存目录',
                            path: mediaDirs ? mediaDirs[1] : '加载中…',
                            isCustom: Boolean(settings.recordings_dir),
                          },
                          {
                            kind: 'models',
                            label: '本地模型目录',
                            path: modelsDir || '加载中…',
                            isCustom: Boolean(settings.models_dir),
                          },
                        ] as const
                      ).map((row) => (
                        <div
                          key={row.kind}
                          className="px-4 py-3.5 flex items-center justify-between gap-4"
                        >
                          <div className="min-w-0">
                            <div className="text-[13px] font-medium text-[var(--text-primary)]">
                              {row.label}
                            </div>
                            <div
                              title={row.path}
                              className="text-xs font-mono text-[var(--text-muted)] truncate mt-0.5"
                            >
                              {row.path}
                            </div>
                          </div>
                          <div className="shrink-0 flex items-center gap-1.5">
                            {row.isCustom && (
                              <button
                                type="button"
                                onClick={() => handleResetSaveDir(row.kind)}
                                aria-label={`恢复默认${row.label}`}
                                className="p-1.5 rounded-lg text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)] cursor-pointer transition"
                                title="恢复默认目录"
                              >
                                <RotateCcw className="w-4 h-4" />
                              </button>
                            )}
                            <button
                              type="button"
                              onClick={() => handlePickSaveDir(row.kind)}
                              className="px-2.5 py-1.5 rounded-lg text-xs font-medium app-btn-subtle inline-flex items-center gap-1.5 cursor-pointer"
                            >
                              <FolderCog className="w-4 h-4" />
                              更改
                            </button>
                            <button
                              type="button"
                              onClick={() =>
                                invoke('open_media_dir', { kind: row.kind }).catch(() => {})
                              }
                              aria-label={`打开${row.label}`}
                              className="p-1.5 rounded-lg app-btn-subtle cursor-pointer"
                              title="在文件资源管理器中打开"
                            >
                              <FolderOpen className="w-4 h-4" />
                            </button>
                          </div>
                        </div>
                      ))}
                    </div>
                  </section>

                  {/* 4. 全局快捷键（点击键值胶囊直接录入自定义组合键） */}
                  <section className="w-full space-y-2.5">
                    <div className="flex items-center justify-between">
                      <div className="flex items-center gap-2">
                        <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                          全局快捷键
                        </h2>
                        <span className="text-xs text-[var(--text-muted)]">
                          点击按键区域即可自定义
                        </span>
                      </div>
                      {hasCustomHotkeys && (
                        <button
                          type="button"
                          onClick={handleResetHotkeys}
                          className="inline-flex items-center gap-1 px-2 py-1 rounded-lg text-xs text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)] cursor-pointer transition"
                        >
                          <RotateCcw className="w-3.5 h-3.5" />
                          恢复默认
                        </button>
                      )}
                    </div>

                    <div className="rounded-xl app-card p-3 grid grid-cols-1 sm:grid-cols-2 gap-2">
                      {HOTKEY_ITEMS.map((item) => {
                        const isRecording = recordingHotkey === item.field;
                        const value = settings.hotkeys[item.field] || DEFAULT_HOTKEYS[item.field];
                        return (
                          <div
                            key={item.field}
                            className="flex items-center justify-between gap-2 px-3 py-2 rounded-lg bg-[var(--bg-subtle)] text-[13px]"
                          >
                            <span className="text-[var(--text-secondary)] truncate">
                              {item.label}
                            </span>
                            <button
                              type="button"
                              data-hotkey-pill
                              onClick={() => handleStartHotkeyRecording(item.field)}
                              title={isRecording ? '按 Esc 取消录入' : '点击自定义快捷键'}
                              className={`shrink-0 min-w-[76px] px-2.5 py-1 rounded-md font-mono tabular-nums text-xs text-center transition-all cursor-pointer ${
                                isRecording
                                  ? 'border bg-[var(--ink-soft)] border-[var(--ink)] ring-2 ring-[var(--ink-soft)] text-[var(--ink)]'
                                  : 'app-kbd text-[var(--text-primary)] hover:border-[var(--ink)]'
                              }`}
                            >
                              {isRecording ? hotkeyPreview || '请按键…' : value}
                            </button>
                          </div>
                        );
                      })}
                    </div>
                  </section>
                </div>

                {/* 右列：音频与字幕 / 自定义 AI 接口 / 轻量录屏 */}
                <div className="space-y-5 min-w-0">
                  {/* 5. 音频与悬浮字幕设置 */}
                  <section className="w-full space-y-2.5">
                    <div className="flex items-center justify-between">
                      <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                        音频与悬浮字幕
                      </h2>
                      <button
                        type="button"
                        onClick={refreshDevices}
                        aria-label="刷新音频设备"
                        className="p-1.5 rounded-lg text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-subtle)] cursor-pointer transition"
                        title="刷新音频设备"
                      >
                        <RefreshCw className="w-3.5 h-3.5" />
                      </button>
                    </div>

                    <div className="rounded-xl app-card p-4 space-y-5">
                      <div className="grid grid-cols-1 sm:grid-cols-3 gap-3.5">
                        <div className="space-y-2">
                          <label className="text-xs font-medium text-[var(--text-primary)] block">
                            捕获音频输出设备
                          </label>
                          <ThemedSelect<string>
                            value={settings.audio_device_id ?? ''}
                            isLight={isLight}
                            className="w-full py-2"
                            onChange={(val) =>
                              persistSettings(
                                { ...settings, audio_device_id: val || null },
                                true,
                              )
                            }
                            options={[
                              { value: '', label: '系统默认播放设备' },
                              ...devices.map((d) => ({
                                value: d.id,
                                label: `${d.name}${d.is_default ? '（默认）' : ''}`,
                              })),
                            ]}
                          />
                        </div>

                        <div className="space-y-2">
                          <label className="text-xs font-medium text-[var(--text-primary)] block">
                            识别语种偏好
                          </label>
                          <ThemedSelect<string>
                            value={settings.source_lang || 'auto'}
                            isLight={isLight}
                            className="w-full py-2"
                            onChange={(val) =>
                              persistSettings({ ...settings, source_lang: val }, true)
                            }
                            options={[
                              { value: 'auto', label: '自动识别' },
                              { value: 'en', label: '英语' },
                              { value: 'ja', label: '日语' },
                              { value: 'ko', label: '韩语' },
                              { value: 'yue', label: '粤语' },
                            ]}
                          />
                        </div>

                        <div className="space-y-2">
                          <label className="text-xs font-medium text-[var(--text-primary)] block">
                            语音触发灵敏度
                          </label>
                          <ThemedSelect<VadSensitivity>
                            value={settings.vad_sensitivity ?? 'high'}
                            isLight={isLight}
                            className="w-full py-2"
                            onChange={(val) =>
                              persistSettings({ ...settings, vad_sensitivity: val }, true)
                            }
                            options={[
                              { value: 'high', label: '高灵敏度' },
                              { value: 'standard', label: '标准均衡' },
                              { value: 'noise_resistant', label: '强抗噪' },
                            ]}
                          />
                        </div>
                      </div>

                      <div className="grid grid-cols-1 md:grid-cols-2 gap-5">
                        <div className="space-y-2">
                          <div className="flex justify-between text-xs">
                            <span className="text-[var(--text-secondary)]">字幕字号</span>
                            <span className="font-mono tabular-nums text-[var(--text-muted)]">
                              {settings.overlay.font_size} px
                            </span>
                          </div>
                          <input
                            type="range"
                            min={14}
                            max={34}
                            step={1}
                            value={settings.overlay.font_size}
                            onChange={(e) =>
                              persistSettingsDebounced({
                                ...settings,
                                overlay: { ...settings.overlay, font_size: Number(e.target.value) },
                              })
                            }
                            className="w-full accent-[var(--ink)] cursor-pointer"
                          />
                        </div>

                        <div className="space-y-2">
                          <div className="flex justify-between text-xs">
                            <span className="text-[var(--text-secondary)]">字幕背景不透明度</span>
                            <span className="font-mono tabular-nums text-[var(--text-muted)]">
                              {Math.round(settings.overlay.bg_opacity * 100)}%
                            </span>
                          </div>
                          <input
                            type="range"
                            min={0}
                            max={0.95}
                            step={0.05}
                            value={settings.overlay.bg_opacity}
                            onChange={(e) =>
                              persistSettingsDebounced({
                                ...settings,
                                overlay: {
                                  ...settings.overlay,
                                  bg_opacity: Number(e.target.value),
                                },
                              })
                            }
                            className="w-full accent-[var(--ink)] cursor-pointer"
                          />
                        </div>
                      </div>

                      <div className="grid grid-cols-1 sm:grid-cols-3 gap-3 pt-1">
                        <div className="flex items-center justify-between rounded-lg px-3 py-2.5 bg-[var(--bg-subtle)]">
                          <span className="text-xs text-[var(--text-primary)]">双语对照</span>
                          <ToggleSwitch
                            checked={settings.overlay.bilingual}
                            onChange={(val) =>
                              persistSettings({
                                ...settings,
                                overlay: { ...settings.overlay, bilingual: val },
                              })
                            }
                          />
                        </div>

                        <div className="flex items-center justify-between rounded-lg px-3 py-2.5 bg-[var(--bg-subtle)]">
                          <span className="text-xs text-[var(--text-primary)]">默认穿透</span>
                          <ToggleSwitch
                            checked={settings.overlay.click_through}
                            onChange={(val) =>
                              persistSettings({
                                ...settings,
                                overlay: { ...settings.overlay, click_through: val },
                              })
                            }
                          />
                        </div>

                        <div className="flex items-center justify-between rounded-lg px-3 py-2.5 bg-[var(--bg-subtle)]">
                          <span className="text-xs text-[var(--text-primary)]">电平指示</span>
                          <ToggleSwitch
                            checked={settings.overlay.show_audio_meter}
                            onChange={(val) =>
                              persistSettings({
                                ...settings,
                                overlay: { ...settings.overlay, show_audio_meter: val },
                              })
                            }
                          />
                        </div>
                      </div>

                      {/* 字幕外观即时预览 */}
                      <div className="rounded-lg p-4 bg-[#131312] border border-[var(--border-hairline)] flex items-center justify-center">
                        <div
                          className="w-full max-w-lg rounded-xl px-4 py-2.5 text-center"
                          style={{
                            backgroundColor: `rgba(9, 9, 11, ${settings.overlay.bg_opacity.toFixed(2)})`,
                          }}
                        >
                          {settings.overlay.bilingual && (
                            <div
                              className="text-white/70 subtitle-shadow"
                              style={{
                                fontSize: `${Math.max(12, Math.round(settings.overlay.font_size * 0.72))}px`,
                              }}
                            >
                              Real-time local subtitle preview.
                            </div>
                          )}
                          <div
                            className="text-white font-semibold subtitle-shadow mt-0.5"
                            style={{ fontSize: `${settings.overlay.font_size}px` }}
                          >
                            实时字幕外观预览
                          </div>
                        </div>
                      </div>
                    </div>
                  </section>

                  {/* 6. 自定义 AI 翻译接口 */}
                  <section data-scroll-target="custom_api" className="w-full space-y-2.5">
                    <div className="flex items-center justify-between">
                      <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                        自定义 AI 翻译接口
                      </h2>
                      <button
                        type="button"
                        disabled={Boolean(testingTrans)}
                        onClick={() => handleTestTranslator('custom_api')}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium app-btn-subtle disabled:opacity-50 cursor-pointer"
                      >
                        {testingTrans === 'custom_api' && (
                          <Loader2 className="w-3.5 h-3.5 animate-spin" />
                        )}
                        测试连接
                      </button>
                    </div>
                    <div
                      className={`rounded-xl app-card p-4 ${
                        highlightedTargets.includes('custom_api') ? 'app-attention-flash' : ''
                      }`}
                    >
                      {renderCustomApiForm()}
                    </div>
                  </section>

                  {/* 7. 轻量录屏参数设置 */}
                  <section className="w-full space-y-2.5">
                    <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                      轻量录屏
                    </h2>
                    {(() => {
                      const recCfg: RecorderSettingsConfig = {
                        ...DEFAULT_RECORDER,
                        ...(settings.recorder ?? {}),
                      };
                      const updateRecorder = (patch: Partial<RecorderSettingsConfig>) =>
                        persistSettings({
                          ...settings,
                          recorder: { ...recCfg, ...patch },
                        });

                      return (
                        <div className="rounded-xl app-card p-4 space-y-4">
                          <div className="grid grid-cols-1 sm:grid-cols-3 gap-3.5">
                            <div className="space-y-1.5">
                              <label className="text-xs font-medium text-[var(--text-secondary)] block">
                                输出分辨率
                              </label>
                              <ThemedSelect<RecorderResolution>
                                value={recCfg.resolution}
                                isLight={isLight}
                                className="w-full py-2"
                                onChange={(val) => updateRecorder({ resolution: val })}
                                options={[
                                  { value: 'original', label: '原画质' },
                                  { value: '1080p', label: '1080p' },
                                  { value: '720p', label: '720p' },
                                ]}
                              />
                            </div>

                            <div className="space-y-1.5">
                              <label className="text-xs font-medium text-[var(--text-secondary)] block">
                                MP4 帧率
                              </label>
                              <ThemedSelect<number>
                                value={recCfg.mp4_fps}
                                isLight={isLight}
                                className="w-full py-2"
                                onChange={(val) => updateRecorder({ mp4_fps: val })}
                                options={[
                                  { value: 24, label: '24 FPS' },
                                  { value: 30, label: '30 FPS' },
                                  { value: 60, label: '60 FPS' },
                                ]}
                              />
                            </div>

                            <div className="space-y-1.5">
                              <label className="text-xs font-medium text-[var(--text-secondary)] block">
                                MP4 视频码率
                              </label>
                              <ThemedSelect<number>
                                value={recCfg.mp4_bitrate_mbps}
                                isLight={isLight}
                                className="w-full py-2"
                                onChange={(val) => updateRecorder({ mp4_bitrate_mbps: val })}
                                options={[
                                  { value: 0, label: '自动' },
                                  { value: 2, label: '2 Mbps' },
                                  { value: 4, label: '4 Mbps' },
                                  { value: 8, label: '8 Mbps' },
                                  { value: 12, label: '12 Mbps' },
                                  { value: 20, label: '20 Mbps' },
                                ]}
                              />
                            </div>

                            <div className="space-y-1.5">
                              <label className="text-xs font-medium text-[var(--text-secondary)] block">
                                默认录制格式
                              </label>
                              <ThemedSelect<RecordingFormat>
                                value={recCfg.default_format}
                                isLight={isLight}
                                className="w-full py-2"
                                onChange={(val) => updateRecorder({ default_format: val })}
                                options={[
                                  { value: 'mp4', label: 'MP4' },
                                  { value: 'gif', label: 'GIF' },
                                ]}
                              />
                            </div>

                            <div className="space-y-1.5">
                              <label className="text-xs font-medium text-[var(--text-secondary)] block">
                                GIF 帧率
                              </label>
                              <ThemedSelect<number>
                                value={recCfg.gif_fps}
                                isLight={isLight}
                                className="w-full py-2"
                                onChange={(val) => updateRecorder({ gif_fps: val })}
                                options={[
                                  { value: 8, label: '8 FPS' },
                                  { value: 10, label: '10 FPS' },
                                  { value: 12, label: '12 FPS' },
                                  { value: 15, label: '15 FPS' },
                                  { value: 20, label: '20 FPS' },
                                ]}
                              />
                            </div>

                            <div className="space-y-1.5">
                              <label className="text-xs font-medium text-[var(--text-secondary)] block">
                                GIF 最大宽度
                              </label>
                              <ThemedSelect<number>
                                value={recCfg.gif_max_width}
                                isLight={isLight}
                                className="w-full py-2"
                                onChange={(val) => updateRecorder({ gif_max_width: val })}
                                options={[
                                  { value: 640, label: '640 px' },
                                  { value: 800, label: '800 px' },
                                  { value: 960, label: '960 px' },
                                  { value: 1280, label: '1280 px' },
                                  { value: 0, label: '不缩放' },
                                ]}
                              />
                            </div>
                          </div>

                          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-1">
                            <div className="flex items-center justify-between rounded-lg px-3 py-2.5 bg-[var(--bg-subtle)]">
                              <span className="text-xs text-[var(--text-primary)]">录制系统声音</span>
                              <ToggleSwitch
                                checked={recCfg.record_audio}
                                onChange={(val) => updateRecorder({ record_audio: val })}
                              />
                            </div>

                            <div className="flex items-center justify-between rounded-lg px-3 py-2.5 bg-[var(--bg-subtle)]">
                              <span className="text-xs text-[var(--text-primary)]">录制鼠标光标</span>
                              <ToggleSwitch
                                checked={recCfg.show_cursor}
                                onChange={(val) => updateRecorder({ show_cursor: val })}
                              />
                            </div>
                          </div>
                        </div>
                      );
                    })()}
                  </section>
                </div>
              </div>
            </div>
          )}
        </main>
      </div>
    </div>
  );
}
