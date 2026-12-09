import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import type { Editor, JSONContent } from '@tiptap/core';
import { TaskItem, TaskList } from '@tiptap/extension-list';
import { EditorContent, useEditor, useEditorState } from '@tiptap/react';
import StarterKit from '@tiptap/starter-kit';
import {
  Bold, ImagePlus, Italic, List, ListChecks, Pin, SlidersHorizontal, StickyNote, X,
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

function NoteEditor({ record, theme }: { record: NoteRecord; theme: ThemeMode }) {
  const [nativeWindow] = useState(getCurrentWindow);
  const [pinned, setPinned] = useState(record.pinned);
  const [opacity, setOpacity] = useState(record.opacity);
  const [showOpacity, setShowOpacity] = useState(false);
  const [showFormatting, setShowFormatting] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [closing, setClosing] = useState(false);
  const editorRef = useRef<Editor | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const preferences = useRef({ pinned: record.pinned, opacity: record.opacity });
  const revision = useRef(0);
  const persisted = useRef(0);
  const saveTimer = useRef<number | null>(null);
  const currentSave = useRef<Promise<void> | null>(null);
  const isClosing = useRef(false);
  const uploads = useRef(new Set<Promise<void>>());

  const save = useCallback((): Promise<void> => {
    if (currentSave.current) return currentSave.current;
    if (persisted.current >= revision.current) return Promise.resolve();
    setSaving(true);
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
        setSaving(false);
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
    selector: ({ editor: current }) => ({
      selected: Boolean(current && !current.state.selection.empty),
      bold: current?.isActive('bold') ?? false,
      italic: current?.isActive('italic') ?? false,
      list: current?.isActive('bulletList') ?? false,
      tasks: current?.isActive('taskList') ?? false,
      empty: current?.isEmpty ?? true,
    }),
  });

  const close = useCallback(async () => {
    if (isClosing.current) return;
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
      await invoke('note_close');
    } catch (reason) {
      isClosing.current = false;
      setClosing(false);
      editorRef.current?.setEditable(true, false);
      setError(String(reason));
    }
  }, [save]);

  useEffect(() => {
    const subscriptions = [
      nativeWindow.onCloseRequested((event) => {
        event.preventDefault();
        void close();
      }),
      nativeWindow.onMoved(markChanged),
      nativeWindow.onResized(markChanged),
    ];
    return () => {
      if (saveTimer.current !== null) window.clearTimeout(saveTimer.current);
      for (const subscription of subscriptions) {
        void subscription.then((unlisten) => unlisten()).catch(() => {});
      }
    };
  }, [nativeWindow, close, markChanged]);

  const togglePinned = async () => {
    const next = !preferences.current.pinned;
    try {
      await nativeWindow.setAlwaysOnTop(next);
      preferences.current.pinned = next;
      setPinned(next);
      markChanged();
    } catch (reason) {
      setError(String(reason));
    }
  };

  const formatting = [
    { title: '加粗', Icon: Bold, active: selection?.bold, run: () => editor?.chain().focus().toggleBold().run() },
    { title: '斜体', Icon: Italic, active: selection?.italic, run: () => editor?.chain().focus().toggleItalic().run() },
    { title: '项目列表', Icon: List, active: selection?.list, run: () => editor?.chain().focus().toggleBulletList().run() },
    { title: '待办清单', Icon: ListChecks, active: selection?.tasks, run: () => editor?.chain().focus().toggleTaskList().run() },
  ];

  return (
    <div
      className="note-window"
      data-theme={theme}
      style={{ '--note-opacity': opacity / 100 } as React.CSSProperties}
      onKeyDown={(event) => {
        if (event.nativeEvent.isComposing) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          if (showOpacity) setShowOpacity(false);
          else void close();
        } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's') {
          event.preventDefault();
          void save().catch(() => {});
        }
      }}
    >
      <header className="note-heading" onMouseDown={(event) => {
        if (event.button === 0 && !(event.target as HTMLElement).closest('button')) {
          void nativeWindow.startDragging().catch((reason) => setError(String(reason)));
        }
      }}>
        <div className="note-title"><StickyNote size={16} /><span>便签</span></div>
        <div className="note-controls">
          <button type="button" className="note-control" title={pinned ? '取消置顶' : '保持置顶'}
            aria-label={pinned ? '取消置顶' : '保持置顶'} aria-pressed={pinned} disabled={closing}
            onClick={() => void togglePinned()}><Pin size={15} /></button>
          <button type="button" className="note-control" title="背景透明度" aria-label="背景透明度"
            aria-expanded={showOpacity} disabled={closing}
            onClick={() => setShowOpacity(!showOpacity)}><SlidersHorizontal size={15} /></button>
          <button type="button" className="note-control note-close" title="收起便签（Esc）"
            aria-label="收起便签" disabled={closing}
            onClick={() => void close()}><X size={16} /></button>
        </div>
      </header>

      {showOpacity && (
        <label className="note-opacity">
          <span>背景不透明度</span>
          <input type="range" min="40" max="100" value={opacity} disabled={closing}
            onChange={(event) => {
              const next = Number(event.currentTarget.value);
              preferences.current.opacity = next;
              setOpacity(next);
              markChanged();
            }} />
          <output>{opacity}%</output>
        </label>
      )}

      <div className="note-page">
        {selection?.empty && <span className="note-placeholder">记点什么…</span>}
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

      <footer className="note-footer">
        <div className="note-controls">
          <button type="button" className="note-control" title="格式" aria-label="格式"
            aria-expanded={showFormatting || selection?.selected} disabled={!editor || closing}
            onClick={() => setShowFormatting(!showFormatting)}><Bold size={15} /></button>
          {(showFormatting || selection?.selected) && formatting.map(({ title, Icon, active, run }) => (
            <button key={title} type="button" className="note-control" title={title} aria-label={title}
              aria-pressed={active} disabled={closing} onMouseDown={(event) => event.preventDefault()}
              onClick={run}><Icon size={15} /></button>
          ))}
          <button type="button" className="note-control" title="插入图片" aria-label="插入图片"
            disabled={!editor || closing} onClick={() => fileInput.current?.click()}><ImagePlus size={16} /></button>
          <input ref={fileInput} type="file" accept="image/png,image/jpeg,image/webp,image/gif,image/bmp"
            multiple hidden onChange={(event) => {
              insertImages(Array.from(event.currentTarget.files ?? []));
              event.currentTarget.value = '';
            }} />
        </div>
        <span className="note-status" role="status">{closing ? '正在收起…' : saving ? '保存中…' : ''}</span>
      </footer>
    </div>
  );
}
