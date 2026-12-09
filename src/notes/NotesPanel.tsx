import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Pin, RotateCcw, Search, StickyNote, Trash2 } from 'lucide-react';

interface NoteSummary {
  id: number;
  preview: string;
  updated_at: number;
  pinned: boolean;
}

const dateFormat = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium', timeStyle: 'short' });

export function NotesPanel() {
  const [query, setQuery] = useState('');
  const [deleted, setDeleted] = useState(false);
  const [notes, setNotes] = useState<NoteSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [undo, setUndo] = useState<number | null>(null);

  useEffect(() => {
    let active = true;
    let request = 0;
    const refresh = () => {
      const current = ++request;
      invoke<NoteSummary[]>('note_list', { query, deleted })
        .then((items) => {
          if (active && current === request) {
            setNotes(items);
            setLoading(false);
          }
        })
        .catch((reason) => {
          if (active && current === request) {
            setError(String(reason));
            setLoading(false);
          }
        });
    };
    const timer = window.setTimeout(refresh, 120);
    const subscription = listen('notes:changed', refresh);
    return () => {
      active = false;
      window.clearTimeout(timer);
      void subscription.then((unlisten) => unlisten()).catch(() => {});
    };
  }, [query, deleted]);

  const run = async (command: string, args?: Record<string, unknown>, after?: () => void) => {
    setError(null);
    try {
      await invoke(command, args);
      after?.();
    } catch (reason) {
      setError(String(reason));
    }
  };

  const switchShelf = (next: boolean) => {
    if (next === deleted) return;
    setDeleted(next);
    setLoading(true);
  };

  return (
    <section className="space-y-4 w-full">
      <h1 className="text-[18px] font-semibold tracking-tight text-[var(--text-primary)]">便签</h1>

      <div className="flex flex-wrap gap-2">
        <label className="app-input min-w-[170px] flex-1 flex items-center gap-2 rounded-lg px-3">
          <Search className="w-4 h-4 text-[var(--text-muted)] shrink-0" />
          <input type="search" aria-label="搜索便签" placeholder="搜索正文或网址" value={query}
            className="w-full bg-transparent h-9 text-sm text-[var(--text-primary)] outline-none"
            onChange={(event) => {
              setLoading(true);
              setQuery(event.currentTarget.value);
            }} />
        </label>
        <div className="app-card rounded-lg flex items-center p-0.5">
          {[{ value: false, label: '全部便签' }, { value: true, label: '最近删除' }].map(({ value, label }) => (
            <button type="button" key={label} aria-pressed={deleted === value}
              onClick={() => switchShelf(value)}
              className={`rounded-md px-2.5 py-1.5 cursor-pointer whitespace-nowrap text-xs ${deleted === value ? 'app-nav-active font-medium text-[var(--text-primary)]' : 'text-[var(--text-secondary)]'}`}>
              {label}
            </button>
          ))}
        </div>
      </div>

      {error && <p role="alert" className="rounded-lg bg-rose-500/10 px-3 py-2 text-sm text-rose-500">{error}</p>}
      {undo !== null && (
        <div className="app-card rounded-lg flex items-center gap-3 px-3 py-2 text-xs text-[var(--text-secondary)]" role="status">
          便签已删除
          <button type="button" className="cursor-pointer underline"
            onClick={() => void run('note_set_deleted', { id: undo, deleted: false }, () => setUndo(null))}>撤销</button>
        </div>
      )}

      {loading ? (
        <p role="status" className="px-3 py-7 text-center text-sm text-[var(--text-muted)]">正在读取便签…</p>
      ) : notes.length ? (
        <ul className="space-y-2">
          {notes.map((note) => (
            <li key={note.id} className="app-card-interactive flex items-center rounded-xl px-2">
              <button type="button" disabled={deleted} title={note.preview}
                className="flex flex-1 min-w-0 items-center gap-3 text-left px-2 py-3 cursor-pointer disabled:cursor-default"
                onClick={() => void run('note_open', { id: note.id })}>
                <span className="bg-amber-500/12 text-amber-500 rounded-lg p-2 shrink-0">
                  <StickyNote className="w-4 h-4" />
                </span>
                <span className="min-w-0">
                  <span className="flex items-center gap-2 text-sm text-[var(--text-primary)]">
                    <span className="truncate">{note.preview}</span>
                    {note.pinned && <Pin aria-label="置顶" className="w-3 h-3 shrink-0 text-amber-500" />}
                  </span>
                  <time className="block text-[11px] text-[var(--text-muted)]">
                    {dateFormat.format(note.updated_at)}
                  </time>
                </span>
              </button>
              <button type="button" title={deleted ? '恢复便签' : '删除便签'} aria-label={deleted ? '恢复便签' : '删除便签'}
                className="shrink-0 rounded-lg p-2 text-[var(--text-muted)] hover:bg-amber-500/10 hover:text-amber-500 cursor-pointer"
                onClick={() => void run('note_set_deleted', { id: note.id, deleted: !deleted }, () => setUndo(deleted ? null : note.id))}>
                {deleted ? <RotateCcw className="w-4 h-4" /> : <Trash2 className="w-4 h-4" />}
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <p className="px-3 py-9 text-center text-sm text-[var(--text-muted)]">
          {query.trim() ? '没有匹配的便签' : deleted ? '最近没有删除的便签' : '还没有便签'}
        </p>
      )}
    </section>
  );
}
