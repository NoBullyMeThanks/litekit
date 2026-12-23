import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import type { Editor, JSONContent } from '@tiptap/core';
import { TaskItem, TaskList } from '@tiptap/extension-list';
import { EditorContent, useEditor, useEditorState } from '@tiptap/react';
import StarterKit from '@tiptap/starter-kit';
import {
  Bold, Check, ClipboardPaste, Copy, ImagePlus, Italic, List, ListChecks, Pin, PinOff,
  Scissors, StickyNote, X,
} from 'lucide-react';
import type { AppSettings, ThemeMode } from '../shared/types';
import { NoteImage } from './NoteImage';

interface NoteRecord {
  id: number;
  document: JSONContent;
  pinned: boolean;
  opacity: number;
}

const editorExtensions = [
  StarterKit.configure({
    heading: { levels: [1, 2, 3] },
    link: { openOnClick: false, autolink: true, linkOnPaste: true, defaultProtocol: 'https' },
  }),
  TaskList,
  TaskItem.configure({ nested: true }),
  NoteImage,
];

const MENU_MARGIN = 8;

export function NoteApp() {
  const [theme, setTheme] = useState<ThemeMode>(
    () => new URLSearchParams(location.search).get('theme') === 'light' ? 'light' : 'dark',
  );
  const [record, setRecord] = useState<NoteRecord | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    invoke<NoteRecord>('note_get')
      .then((note) => { if (active) setRecord(note); })
      .catch((reason) => { if (active) setError(String(reason)); });
    invoke<AppSettings>('get_settings')
      .then((settings) => { if (active) setTheme(settings.theme); })
      .catch(() => {});
    const subscription = listen<AppSettings>('settings:updated', ({ payload }) => {
      if (active) setTheme(payload.theme);
    });
    return () => {
      active = false;
      void subscription.then((unlisten) => unlisten()).catch(() => {});
    };
  }, []);

  if (record) return <NoteEditor record={record} theme={theme} />;
  return (
    <div className="note-window note-loading" data-theme={theme}>
      <span role={error ? 'alert' : 'status'}>{error ?? '正在打开便签…'}</span>
      {error && (
        <button className="note-control" aria-label="关闭" onClick={() => void getCurrentWindow().close()}>
          <X size={15} />
        </button>
      )}
    </div>
  );
}

interface NoteMenuState {
  x: number;
  y: number;
  left: number;
  top: number;
  measuring: boolean;
}

interface PaperSize {
  w: number;
  h: number;
}

function NoteEditor({ record, theme }: { record: NoteRecord; theme: ThemeMode }) {
  const [nativeWindow] = useState(getCurrentWindow);
  const [pinned, setPinned] = useState(record.pinned);
  const [opacity, setOpacity] = useState(record.opacity);
  const [menu, setMenu] = useState<NoteMenuState | null>(null);
  const [paperSize, setPaperSize] = useState<PaperSize | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [closing, setClosing] = useState(false);
  const editorRef = useRef<Editor | null>(null);
  const windowRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const preferences = useRef({ pinned: record.pinned, opacity: record.opacity });
  const revision = useRef(0);
  const persisted = useRef(0);
  const saveTimer = useRef<number | null>(null);
  const currentSave = useRef<Promise<void> | null>(null);
  const isClosing = useRef(false);
  const uploads = useRef(new Set<Promise<void>>());
  const menuOpen = useRef(false);
  const deferredSave = useRef(false);
  const grown = useRef(false);
  const paperRef = useRef<PaperSize | null>(null);
  const prefsTimer = useRef<number | null>(null);

  const save = useCallback((silent = false): Promise<void> => {
    if (menuOpen.current) {
      deferredSave.current = true;
      return Promise.resolve();
    }
    if (currentSave.current) return currentSave.current;
    if (persisted.current >= revision.current) return Promise.resolve();
    if (!silent) setSaving(true);
    const task = (async () => {
      try {
        while (persisted.current < revision.current) {
          const version = revision.current;
          const document = editorRef.current?.getJSON();
          if (!document) return;
          await invoke('note_save', { document, ...preferences.current });
          persisted.current = version;
        }
        setSaveError(null);
      } catch (reason) {
        setSaveError(String(reason));
        throw reason;
      } finally {
        if (!silent) setSaving(false);
      }
    })();
    const finished = task.finally(() => { currentSave.current = null; });
    currentSave.current = finished;
    return finished;
  }, []);

  const markChanged = useCallback(() => {
    revision.current++;
    if (saveTimer.current !== null) window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => {
      saveTimer.current = null;
      void save().catch(() => {});
    }, 250);
  }, [save]);

  // 只保存窗口偏好（置顶 / 透明度 / 位置尺寸），不会触发「保存中」状态。
  const persistPrefs = useCallback((immediate = false) => {
    const run = () => {
      prefsTimer.current = null;
      void invoke('note_save_prefs', {
        pinned: preferences.current.pinned,
        opacity: preferences.current.opacity,
        saveBounds: !menuOpen.current,
      }).catch((reason) => setError(String(reason)));
    };
    if (prefsTimer.current !== null) {
      window.clearTimeout(prefsTimer.current);
      prefsTimer.current = null;
    }
    if (immediate) run();
    else prefsTimer.current = window.setTimeout(run, 250);
  }, []);

  const flushPrefs = useCallback(async () => {
    if (prefsTimer.current !== null) {
      window.clearTimeout(prefsTimer.current);
      prefsTimer.current = null;
    }
    await invoke('note_save_prefs', {
      pinned: preferences.current.pinned,
      opacity: preferences.current.opacity,
      saveBounds: true,
    });
  }, []);

  const insertImages = useCallback((files: File[]) => {
    if (isClosing.current || files.length === 0) return;
    setError(null);
    const upload = (async () => {
      for (const file of files) {
        try {
          const image = await invoke<{ id: number; mime: string }>('note_add_image', await file.arrayBuffer());
          const editor = editorRef.current;
          if (!editor || editor.isDestroyed) return;
          const insert = editor.chain().insertContent({
            type: 'noteImage',
            attrs: { imageId: image.id, mime: image.mime },
          });
          if (!isClosing.current) insert.focus();
          if (!insert.run()) setError('当前位置无法插入图片，请将光标移到正文后重试');
        } catch (reason) {
          setError(String(reason));
        }
      }
    })();
    uploads.current.add(upload);
    void upload.finally(() => uploads.current.delete(upload));
  }, []);

  const editor = useEditor({
    extensions: editorExtensions,
    content: record.document,
    autofocus: 'end',
    onUpdate: markChanged,
    onBlur: () => { void save().catch(() => {}); },
    editorProps: {
      attributes: { class: 'note-editor', 'aria-label': '便签正文', 'aria-multiline': 'true', role: 'textbox' },
      handlePaste(_view, event) {
        const files = Array.from(event.clipboardData?.files ?? []);
        if (!files.length) return false;
        event.preventDefault();
        insertImages(files);
        return true;
      },
      handleDrop(view, event) {
        const files = Array.from(event.dataTransfer?.files ?? []);
        if (!files.length) return false;
        event.preventDefault();
        const target = view.posAtCoords({ left: event.clientX, top: event.clientY });
        if (target) editorRef.current?.commands.setTextSelection(target.pos);
        insertImages(files);
        return true;
      },
      handleDOMEvents: {
        click(_view, event) {
          const anchor = (event.target as HTMLElement).closest<HTMLAnchorElement>('a[href]');
          if (!anchor) return false;
          event.preventDefault();
          if (event.ctrlKey || event.metaKey) {
            void invoke('note_open_link', { url: anchor.href }).catch((reason) => setError(String(reason)));
          }
          return true;
        },
      },
    },
  });
  useEffect(() => { editorRef.current = editor; }, [editor]);

  const selection = useEditorState({
    editor,
    selector: ({ editor: current }) => {
      const doc = current?.state.doc;
      // 只有「恰好一个空段落」才算空正文：待办、列表、图片等结构都应让占位提示消失。
      const pristine = Boolean(
        doc
        && doc.childCount === 1
        && doc.firstChild?.type.name === 'paragraph'
        && doc.firstChild.content.size === 0,
      );
      return {
        bold: current?.isActive('bold') ?? false,
        italic: current?.isActive('italic') ?? false,
        list: current?.isActive('bulletList') ?? false,
        tasks: current?.isActive('taskList') ?? false,
        selectionEmpty: current ? current.state.selection.empty : true,
        pristine,
      };
    },
  });

  const dismissMenu = useCallback(async () => {
    setMenu(null);
    if (grown.current) {
      grown.current = false;
      const paper = paperRef.current;
      if (paper) {
        await invoke('note_menu_restore', { width: paper.w, height: paper.h }).catch(() => {});
      }
    }
    setPaperSize(null);
    paperRef.current = null;
    menuOpen.current = false;
    if (deferredSave.current) {
      deferredSave.current = false;
      void save().catch(() => {});
    }
    persistPrefs(true);
  }, [persistPrefs, save]);

  const close = useCallback(async () => {
    if (isClosing.current) return;
    // 菜单打开时窗口是临时扩大的，先恢复尺寸并解除保存暂停，避免把扩展尺寸写进记忆。
    if (menuOpen.current) await dismissMenu();
    isClosing.current = true;
    setClosing(true);
    try {
      editorRef.current?.setEditable(false, false);
      await Promise.all(uploads.current);
      if (saveTimer.current !== null) window.clearTimeout(saveTimer.current);
      revision.current++;
      do {
        await save();
      } while (editorRef.current && persisted.current < revision.current);
      await flushPrefs();
      await invoke('note_close');
    } catch (reason) {
      isClosing.current = false;
      setClosing(false);
      editorRef.current?.setEditable(true, false);
      setError(String(reason));
    }
  }, [dismissMenu, flushPrefs, save]);

  useEffect(() => {
    const subscriptions = [
      nativeWindow.onCloseRequested((event) => {
        event.preventDefault();
        void close();
      }),
      nativeWindow.onMoved(() => { if (!menuOpen.current) persistPrefs(); }),
      nativeWindow.onResized(() => { if (!menuOpen.current) persistPrefs(); }),
    ];
    return () => {
      if (saveTimer.current !== null) window.clearTimeout(saveTimer.current);
      if (prefsTimer.current !== null) window.clearTimeout(prefsTimer.current);
      for (const subscription of subscriptions) {
        void subscription.then((unlisten) => unlisten()).catch(() => {});
      }
    };
  }, [nativeWindow, close, persistPrefs]);

  // 右键菜单：先量尺寸；若会超出纸张，则临时把窗口向右/下扩出透明画布，菜单可画在纸张之外。
  useLayoutEffect(() => {
    if (!menu || !menu.measuring) return;
    const element = menuRef.current;
    const shell = windowRef.current;
    if (!element || !shell) return;
    const rect = element.getBoundingClientRect();
    const paper = { w: Math.round(shell.clientWidth), h: Math.round(shell.clientHeight) };
    const viewportW = window.innerWidth;
    const viewportH = window.innerHeight;
    const needW = Math.max(0, Math.ceil(menu.x + rect.width + MENU_MARGIN - viewportW));
    const needH = Math.max(0, Math.ceil(menu.y + rect.height + MENU_MARGIN - viewportH));
    let cancelled = false;

    const place = (availableW: number, availableH: number) => {
      if (cancelled) return;
      const left = Math.max(MENU_MARGIN, Math.min(menu.x, availableW - rect.width - MENU_MARGIN));
      const top = Math.max(MENU_MARGIN, Math.min(menu.y, availableH - rect.height - MENU_MARGIN));
      setMenu((current) => (current ? { ...current, left, top, measuring: false } : current));
    };

    void (async () => {
      await save(true).catch(() => {});
      if (cancelled) return;
      menuOpen.current = true;
      if (needW === 0 && needH === 0) {
        place(viewportW, viewportH);
        return;
      }
      paperRef.current = paper;
      setPaperSize(paper);
      try {
        const [availableW, availableH] = await invoke<[number, number]>('note_menu_expand', {
          extraWidth: needW,
          extraHeight: needH,
        });
        grown.current = availableW > viewportW + 1 || availableH > viewportH + 1;
        if (!menuRef.current) {
          // 扩展返回前菜单已被关闭：立即恢复窗口
          if (grown.current) {
            grown.current = false;
            await invoke('note_menu_restore', { width: paper.w, height: paper.h }).catch(() => {});
          }
          setPaperSize(null);
          paperRef.current = null;
          menuOpen.current = false;
          return;
        }
        place(availableW, availableH);
      } catch {
        setPaperSize(null);
        paperRef.current = null;
        place(viewportW, viewportH);
      }
    })();

    return () => { cancelled = true; };
  }, [menu, save]);

  useEffect(() => {
    if (!menu) return;
    const onPointerDown = (event: MouseEvent) => {
      if (menuRef.current?.contains(event.target as Node)) return;
      void dismissMenu();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      void dismissMenu();
    };
    const onWindowBlur = () => { void dismissMenu(); };
    window.addEventListener('mousedown', onPointerDown, true);
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('blur', onWindowBlur);
    window.addEventListener('wheel', onWindowBlur, { passive: true, capture: true });
    return () => {
      window.removeEventListener('mousedown', onPointerDown, true);
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('blur', onWindowBlur);
      window.removeEventListener('wheel', onWindowBlur, { capture: true });
    };
  }, [menu, dismissMenu]);

  const togglePinned = async () => {
    const next = !preferences.current.pinned;
    try {
      await nativeWindow.setAlwaysOnTop(next);
      preferences.current.pinned = next;
      setPinned(next);
      persistPrefs();
    } catch (reason) {
      setError(String(reason));
    }
  };

  const changeOpacity = (next: number) => {
    preferences.current.opacity = next;
    setOpacity(next);
    persistPrefs();
  };

  const openContextMenu = (event: React.MouseEvent) => {
    event.preventDefault();
    if (closing || menuOpen.current) return;
    const current = editorRef.current;
    if (current && !current.isDestroyed) {
      const target = current.view.posAtCoords({ left: event.clientX, top: event.clientY });
      if (target) {
        const { from, to } = current.state.selection;
        if (target.pos < from || target.pos > to) {
          current.commands.setTextSelection(target.pos);
        }
      }
    }
    setMenu({ x: event.clientX, y: event.clientY, left: event.clientX, top: event.clientY, measuring: true });
  };

  const runFromMenu = (action: () => void) => {
    void dismissMenu();
    action();
  };

  const copySelection = (cut: boolean) => {
    const current = editorRef.current;
    if (!current || current.state.selection.empty) return;
    current.commands.focus();
    let handled = false;
    try {
      handled = document.execCommand(cut ? 'cut' : 'copy');
    } catch {
      handled = false;
    }
    if (handled) return;
    const { from, to } = current.state.selection;
    const text = current.state.doc.textBetween(from, to, '\n');
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(text).catch(() => {});
    }
    if (cut) current.chain().focus().deleteSelection().run();
  };

  const pastePlainText = () => {
    void invoke<string>('note_read_clipboard_text')
      .then((text) => {
        const current = editorRef.current;
        if (!current || current.isDestroyed) return;
        const escaped = text
          .replace(/\r\n?/g, '\n')
          .replace(/&/g, '&amp;')
          .replace(/</g, '&lt;')
          .replace(/>/g, '&gt;')
          .split('\n')
          .join('<br>');
        current.chain().focus().insertContent(escaped).run();
      })
      .catch((reason) => setError(String(reason)));
  };

  const formatActions = [
    { key: 'bold', title: '加粗', Icon: Bold, active: selection?.bold, run: () => editor?.chain().focus().toggleBold().run() },
    { key: 'italic', title: '斜体', Icon: Italic, active: selection?.italic, run: () => editor?.chain().focus().toggleItalic().run() },
    { key: 'list', title: '项目列表', Icon: List, active: selection?.list, run: () => editor?.chain().focus().toggleBulletList().run() },
    { key: 'tasks', title: '待办清单', Icon: ListChecks, active: selection?.tasks, run: () => editor?.chain().focus().toggleTaskList().run() },
  ];

  return (
    <div
      ref={windowRef}
      className="note-window"
      data-theme={theme}
      style={{
        '--note-opacity': opacity / 100,
        ...(paperSize ? { width: paperSize.w, height: paperSize.h } : null),
      } as React.CSSProperties}
      onKeyDown={(event) => {
        if (event.nativeEvent.isComposing) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          if (menu) void dismissMenu();
          else void close();
        } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's') {
          event.preventDefault();
          void save().catch(() => {});
        }
      }}
    >
      <header
        className={`note-heading${opacity <= 0 ? ' is-transparent' : ''}`}
        style={opacity > 0 ? { opacity: opacity / 100 } : undefined}
        title={opacity <= 0 ? '背景全透明：悬停此处可拖动或关闭，右键正文区调节透明度' : undefined}
        onMouseDown={(event) => {
          if (event.button === 0 && !(event.target as HTMLElement).closest('button')) {
            void nativeWindow.startDragging().catch((reason) => setError(String(reason)));
          }
        }}
      >
        <div className="note-title"><StickyNote size={15} /><span>便签</span></div>
        <div className="note-controls">
          <button type="button" className={`note-control note-pin${pinned ? ' is-pinned' : ''}`}
            title={pinned ? '取消置顶' : '保持置顶'} aria-label={pinned ? '取消置顶' : '保持置顶'}
            aria-pressed={pinned} disabled={closing} onClick={() => void togglePinned()}>
            {pinned ? <Pin size={14} /> : <PinOff size={14} />}
          </button>
          <button type="button" className="note-control note-close" title="收起便签（Esc）"
            aria-label="收起便签" disabled={closing}
            onClick={() => void close()}><X size={15} /></button>
        </div>
      </header>

      <div className="note-page" onContextMenu={openContextMenu}>
        {selection?.pristine && <span className="note-placeholder">记点什么…</span>}
        <EditorContent editor={editor} className="note-content" />
      </div>

      {(error || saveError) && (
        <div className="note-alert" role="alert">
          <span>{saveError ?? error}</span>
          {saveError ? (
            <button type="button" onClick={() => void save().catch(() => {})}>重试保存</button>
          ) : (
            <button type="button" onClick={() => setError(null)}>关闭提示</button>
          )}
        </div>
      )}

      {(closing || saving) && (
        <span className="note-status" role="status">{closing ? '正在收起…' : '保存中…'}</span>
      )}

      <input ref={fileInput} type="file" accept="image/png,image/jpeg,image/webp,image/gif,image/bmp"
        multiple hidden onChange={(event) => {
          insertImages(Array.from(event.currentTarget.files ?? []));
          event.currentTarget.value = '';
        }} />

      {menu && (
        <div ref={menuRef} className="note-menu" role="menu" aria-label="便签操作"
          style={{
            left: menu.left,
            top: menu.top,
            visibility: menu.measuring ? 'hidden' : 'visible',
          }}
          onMouseDown={(event) => {
            // 滑杆需要正常的按下/拖动行为，其它菜单项阻止焦点转移
            if (!(event.target as HTMLElement).closest('input')) event.preventDefault();
          }}>
          <button type="button" role="menuitem" className="note-menu-item"
            disabled={selection?.selectionEmpty} onClick={() => runFromMenu(() => copySelection(true))}>
            <Scissors size={13} /><span>剪切</span>
          </button>
          <button type="button" role="menuitem" className="note-menu-item"
            disabled={selection?.selectionEmpty} onClick={() => runFromMenu(() => copySelection(false))}>
            <Copy size={13} /><span>复制</span>
          </button>
          <button type="button" role="menuitem" className="note-menu-item"
            onClick={() => runFromMenu(pastePlainText)}>
            <ClipboardPaste size={13} /><span>粘贴</span>
          </button>
          <div className="note-menu-sep" role="separator" />
          {formatActions.slice(0, 2).map(({ key, title, Icon, active, run }) => (
            <button key={key} type="button" role="menuitemcheckbox" aria-checked={active}
              className={`note-menu-item${active ? ' is-active' : ''}`}
              onClick={() => runFromMenu(run)}>
              <Icon size={13} /><span>{title}</span>
              {active && <Check className="note-menu-check" size={12} />}
            </button>
          ))}
          <div className="note-menu-sep" role="separator" />
          {formatActions.slice(2).map(({ key, title, Icon, active, run }) => (
            <button key={key} type="button" role="menuitemcheckbox" aria-checked={active}
              className={`note-menu-item${active ? ' is-active' : ''}`}
              onClick={() => runFromMenu(run)}>
              <Icon size={13} /><span>{title}</span>
              {active && <Check className="note-menu-check" size={12} />}
            </button>
          ))}
          <div className="note-menu-sep" role="separator" />
          <button type="button" role="menuitem" className="note-menu-item"
            disabled={!editor || closing}
            onClick={() => runFromMenu(() => fileInput.current?.click())}>
            <ImagePlus size={13} /><span>插入图片</span>
          </button>
          <div className="note-menu-sep" role="separator" />
          <div className="note-menu-opacity">
            <span>透明度</span>
            <input type="range" min={0} max={100} step={1} value={opacity}
              aria-label="背景不透明度" disabled={closing}
              onChange={(event) => changeOpacity(Number(event.currentTarget.value))} />
            <output>{opacity}%</output>
          </div>
        </div>
      )}
    </div>
  );
}
