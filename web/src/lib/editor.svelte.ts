// The files open for editing in one session: which are open, whether each has unsaved changes, and
// keeping them honest against the disk. The text being typed lives in the editor (CodeMirror) itself;
// this holds what the disk had, the revision it was at, and what to do when the two disagree.

import { api, HttpError, type FileText } from './api';
import { t } from './i18n';
import { TimerBag } from './timers';

export interface Doc {
  path: string;
  name: string;
  loading: boolean;
  error: string | null;
  /** The last read found no file (404). */
  missing?: boolean;
  /** What the disk held when last read or saved; the editor starts from this. */
  base: string;
  rev: string | null;
  eol: 'lf' | 'crlf';
  bom: boolean;
  dirty: boolean;
  /** The disk no longer matches what this was based on. */
  conflict: null | 'changed' | 'deleted';
  saving: boolean;
  /** Bumped whenever `base` is replaced from disk, so the editor knows to start over from it. */
  version: number;
  /** Shown as a picture, not text: nothing to edit or save. */
  image?: boolean;
  /** For an image: its size on disk. */
  size?: number;
}

const IMAGE = /\.(png|jpe?g|gif|webp|avif|bmp|ico|svg)$/i;
/** Files the editor shows as pictures. An SVG is a picture too (its text can still be opened elsewhere). */
export const isImage = (path: string) => IMAGE.test(path);

/** What is selected in the file in view, for sending to pi along with a message. */
export interface Selection {
  path: string;
  /** 1-based lines; `text` is empty when nothing is selected (just the cursor). */
  from: number;
  to: number;
  text: string;
}

export interface EditorHost {
  flash(text: string): void;
  ask(o: { title: string; body?: string; items?: string[]; confirm: string; danger?: boolean }): Promise<boolean>;
  /** True when the owning session is the one currently shown on screen (suppresses background stat polls). */
  isActive?(): boolean;
}

/** Dragging a file from the explorer carries this (the path, and which session it belongs to). */
export const FILE_MIME = 'application/x-pi-oven-file';

function read<T>(key: string, fallback: T): T {
  try { const v = localStorage.getItem(key); return v == null ? fallback : (JSON.parse(v) as T); } catch { return fallback; }
}

const nameOf = (p: string) => p.slice(p.lastIndexOf('/') + 1);

const POLL_MS = 2500;

export class Editors {
  docs = $state<Doc[]>([]);
  /** The path of the file in view; null means the conversation. */
  active = $state<string | null>(null);
  /** Called when the conversation is brought back into view. */
  onChatShown: (() => void) | null = null;
  /** Chat and editor side by side (when there is room) instead of one at a time in tabs. */
  split = $state(read('pi-oven.split', true));
  /** The file fills the conversation area, over the message box too (the toggle in the file's footer, or Esc). */
  full = $state(false);
  /** Paths of markdown files shown rendered instead of as text. */
  previewing = $state<string[]>([]);
  /** How much of the width the conversation gets in a split. */
  splitFrac = $state(Math.min(0.7, Math.max(0.3, read('pi-oven.split-frac', 0.5))));
  /** The file that was last in view: what a split keeps showing when no tab is picked. */
  last = $state<string | null>(null);
  /** The file the editor is showing right now (set by the editor), and what is selected in it. */
  inView = $state<string | null>(null);
  selection = $state<Selection | null>(null);
  /** Send the open file along with the next message even with nothing selected. */
  attachFile = $state(false);
  /** A selection the person took off the next message (so it does not come back until the selection changes). */
  dismissed = $state<string | null>(null);
  /** The editor registers how to get the text typed in a file (it may not be the one in view). */
  textOf: ((path: string) => string | null) | null = null;
  /** …and is told when a save went through, so it can mark that text as the saved one. */
  onSaved: ((path: string, text: string) => void) | null = null;
  /** Brings a change made on disk into the editor's text. `applied`: done (n lines touched); `conflict`: it overlaps what was typed;
      `later`: the person is mid-composition; `none`: no editor holds this file yet. */
  applyRemote: ((path: string, f: FileText) => { result: 'applied'; lines: number } | { result: 'conflict' | 'later' | 'none' }) | null = null;

  #timers = new TimerBag();
  #soon: ReturnType<typeof setTimeout> | undefined;
  #polling = false;
  #loadSeq = new Map<string, number>();
  /** A revision seen on disk once: it is only taken in when it is seen again, so a file caught half-written is not. */
  #seen = new Map<string, string>();
  /** Saved, made or renamed here a moment ago: the folder watch telling of it is no news. */
  #saved = new Map<string, number>();
  readonly #key: string;

  constructor(private runtimeId: string, cwd: string, private host: EditorHost) {
    this.#key = `pi-oven.editor:${cwd}`;
    this.#restore();
    this.#timers.interval(() => void this.poll(), POLL_MS);
  }

  dispose() {
    this.#timers.dispose();
  }

  get dirtyCount() {
    return this.docs.filter((d) => d.dirty).length;
  }

  get(path: string) {
    return this.docs.find((d) => d.path === path);
  }

  // ── tabs ────────────────────────────────────────────────────────────────
  async open(path: string) {
    const have = this.get(path);
    if (have) {
      this.activate(path);
      return;
    }
    const doc: Doc = { path, name: nameOf(path), loading: true, error: null, base: '', rev: null, eol: 'lf', bom: false, dirty: false, conflict: null, saving: false, version: 0, image: isImage(path) };
    this.docs.push(doc);
    this.activate(path);
    await this.#load(path);
  }

  activate(path: string | null) {
    this.active = path;
    if (path) this.last = path;
    else this.onChatShown?.();
    this.#persist();
  }

  setSplit(on: boolean) {
    this.split = on;
    try { localStorage.setItem('pi-oven.split', JSON.stringify(on)); } catch { /* private mode */ }
  }

  setSplitFrac(f: number, persist = false) {
    this.splitFrac = Math.min(0.7, Math.max(0.3, f));
    if (persist) try { localStorage.setItem('pi-oven.split-frac', JSON.stringify(this.splitFrac)); } catch { /* private mode */ }
  }

  // ── sending what is in view along with a message ───────────────────────
  get selectionKey() {
    const s = this.selection;
    return s && s.path === this.inView && s.text ? `${s.path}:${s.from}-${s.to}` : null;
  }

  /** What would go with the next message: a selected range (with its text), or just the file when asked for. */
  get context(): { label: string; auto: boolean } | null {
    const p = this.inView;
    if (!p) return null;
    const s = this.selection;
    if (s && s.path === p && s.text && this.dismissed !== this.selectionKey) {
      return { label: `${p}:${s.from}${s.to > s.from ? '-' + s.to : ''}`, auto: true };
    }
    // nothing (more) selected to send: the file itself can still be offered
    return { label: p, auto: this.attachFile };
  }

  /** The text to add to the message, and forget it (a selection is sent once). */
  takeContext(): string {
    const c = this.context;
    const s = this.selection;
    this.attachFile = false;
    if (!c?.auto || !this.inView) return '';
    // a selection that was taken off the message does not come back just because the file was asked for
    if (!s || s.path !== this.inView || !s.text || this.dismissed === this.selectionKey) return `\n\n${t('editor.ctxFile', { path: this.inView ?? '' })}`;
    this.dismissed = this.selectionKey;
    const body = s.text.replace(/\n$/, ''); // a selection that runs to the start of the next line carries its last line break
    const cut = body.length > 30_000 ? body.slice(0, 30_000) + '\n' + t('editor.cut') : body;
    const lang = s.path.includes('.') ? s.path.slice(s.path.lastIndexOf('.') + 1) : '';
    const fence = '`'.repeat(Math.max(3, ...[...cut.matchAll(/`+/g)].map((m) => m[0].length + 1)));
    return `\n\n${t('editor.ctxSel', { label: c.label })}\n${fence}${lang}\n${cut}\n${fence}`;
  }

  async close(path: string, ask = true) {
    const doc = this.get(path);
    if (!doc) return true;
    if (ask && doc.dirty) {
      const ok = await this.host.ask({ title: t('editor.unsavedTitle'), body: t('editor.unsavedBody', { name: doc.name }), confirm: t('editor.discard'), danger: true });
      if (!ok) return false;
    }
    const i = this.docs.findIndex((d) => d.path === path);
    if (i < 0) return true;
    this.docs.splice(i, 1);
    this.#seen.delete(path);
    this.#loadSeq.delete(path);
    if (this.active === path) this.active = this.docs[Math.min(i, this.docs.length - 1)]?.path ?? null;
    if (this.last === path) this.last = this.active ?? this.docs[0]?.path ?? null;
    if (this.docs.length === 0) this.full = false;
    this.previewing = this.previewing.filter((p) => p !== path);
    this.#persist();
    return true;
  }

  async closeOthers(path: string) {
    for (const d of [...this.docs]) if (d.path !== path) await this.close(d.path);
  }

  /** A file or folder was renamed: tabs inside it follow. */
  renamed(from: string, to: string) {
    const remap = (p: string) => (p === from || p.startsWith(from + '/') ? to + p.slice(from.length) : p);
    for (const d of this.docs) {
      if (d.path === from || d.path.startsWith(from + '/')) {
        const was = d.path;
        d.path = remap(was);
        d.name = nameOf(d.path);
        if (this.active === was) this.active = d.path;
        if (this.last === was) this.last = d.path;
        if (this.inView === was) this.inView = d.path;
        const seen = this.#seen.get(was);
        if (seen !== undefined) {
          this.#seen.delete(was);
          this.#seen.set(d.path, seen);
        }
      }
    }
    this.previewing = this.previewing.map(remap);
    if (this.selection) {
      const next = remap(this.selection.path);
      if (next !== this.selection.path) this.selection = { ...this.selection, path: next };
    }
    this.#persist();
  }

  /** A file or folder was deleted from here: its tabs go with it. */
  gone(path: string) {
    for (const d of [...this.docs]) if (d.path === path || d.path.startsWith(path + '/')) void this.close(d.path, false);
  }

  // ── disk ────────────────────────────────────────────────────────────────
  async #load(path: string) {
    const doc = this.get(path);
    if (!doc) return;
    const seq = (this.#loadSeq.get(path) ?? 0) + 1;
    this.#loadSeq.set(path, seq);
    if (doc.image) return this.#loadImage(doc, seq);
    try {
      const f = await api.readFile(this.runtimeId, path);
      if (this.#timers.disposed || this.#loadSeq.get(path) !== seq) return;
      doc.base = f.content;
      doc.rev = f.rev;
      doc.eol = f.eol;
      doc.bom = f.bom;
      doc.dirty = false;
      doc.conflict = null;
      doc.error = null;
      doc.missing = false;
      doc.version++;
    } catch (e) {
      if (this.#timers.disposed || this.#loadSeq.get(path) !== seq) return;
      const st = e instanceof HttpError ? e.status : 0;
      doc.error = st === 415 ? t('editor.err.e415')
        : st === 413 ? t('editor.err.e413')
        : st === 404 ? t('editor.err.e404')
        : st === 403 ? t('editor.err.e403')
        : t('editor.err.read');
      doc.missing = st === 404;
    } finally {
      if (this.#loadSeq.get(path) === seq) doc.loading = false;
    }
  }

  /** An image is only looked at: its revision says when the picture should be fetched again. */
  async #loadImage(doc: Doc, seq: number, retry = true) {
    try {
      let st = (await api.statFiles(this.runtimeId, [doc.path]))[doc.path];
      if (!st && retry && !this.#timers.disposed) {
        // Atomic image replace can briefly report 404; retry once before marking missing.
        await new Promise<void>((r) => { this.#timers.timeout(r, 300); });
        if (this.#timers.disposed || this.#loadSeq.get(doc.path) !== seq) return;
        st = (await api.statFiles(this.runtimeId, [doc.path]))[doc.path];
      }
      if (this.#timers.disposed || this.#loadSeq.get(doc.path) !== seq) return;
      if (!st) {
        doc.error = t('editor.err.e404');
        doc.missing = true;
      } else {
        doc.rev = st.rev;
        doc.size = st.size;
        doc.error = null;
        doc.missing = false;
        doc.version++;
      }
    } catch {
      if (this.#loadSeq.get(doc.path) === seq) doc.error = t('editor.err.read');
    } finally {
      if (this.#loadSeq.get(doc.path) === seq) doc.loading = false;
    }
  }

  /** Throw away what was typed and take what the disk has. */
  async reload(path: string) {
    const doc = this.get(path);
    if (!doc) return;
    doc.loading = true;
    await this.#load(path);
  }

  async save(path: string, overwrite = false) {
    const doc = this.get(path);
    const text = this.textOf?.(path);
    if (!doc || doc.image || doc.saving || doc.error || text == null) return;
    doc.saving = true;
    this.ownChange(path);
    try {
      const r = await api.writeFile(this.runtimeId, { path, content: text, rev: doc.rev, overwrite, eol: doc.eol, bom: doc.bom });
      doc.rev = r.rev;
      this.ownChange(path);
      doc.base = text;
      doc.dirty = (this.textOf?.(path) ?? text) !== text;
      doc.conflict = null;
      this.onSaved?.(path, text);
    } catch (e) {
      if (e instanceof HttpError && e.status === 409) doc.conflict = e.body?.rev === null ? 'deleted' : 'changed';
      else this.host.flash(t('editor.saveFailed', { code: e instanceof HttpError ? ` (${e.status})` : '' }));
    } finally {
      doc.saving = false;
    }
  }

  ownChange(path: string) {
    const now = Date.now();
    this.#saved.set(path, now);
    if (this.#saved.size > 32) {
      for (const [k, at] of this.#saved) if (now - at >= 2000) this.#saved.delete(k);
    }
  }
  savedHere(path: string) {
    return Date.now() - (this.#saved.get(path) ?? 0) < 2000;
  }

  setDirty(path: string, dirty: boolean) {
    const d = this.get(path);
    if (d && d.dirty !== dirty) d.dirty = dirty;
  }

  /** Look at the disk for every open file: what pi (or anything else) changed is brought in, not overwritten. */
  async poll() {
    if (this.#timers.disposed || this.#polling || document.hidden) return;
    if (this.host.isActive && !this.host.isActive()) return;
    const open = this.docs.filter((d) => !d.loading && !d.error);
    if (!open.length) return;
    this.#polling = true;
    let again = false;
    try {
      const now = await api.statFiles(this.runtimeId, open.map((d) => d.path));
      if (this.#timers.disposed) return;
      for (const d of open) {
        if (this.#timers.disposed || !this.get(d.path) || d.saving) continue;
        const st = now[d.path];
        if (st === undefined) continue;
        if (d.image) {
          if (st === null) { d.error = t('editor.err.e404'); d.missing = true; }
          else if (st.rev !== d.rev) { d.rev = st.rev; d.size = st.size; d.version++; }
          continue;
        }
        if (st === null) {
          d.conflict = 'deleted';
        } else if (st.rev !== d.rev) {
          // a writer that truncates and then writes shows a half-empty file for a moment: wait until the same revision shows twice
          if (this.#seen.get(d.path) !== st.rev) {
            this.#seen.set(d.path, st.rev);
            again = true;
            continue;
          }
          if (await this.#bringIn(d, st.rev)) this.#seen.delete(d.path);
        } else {
          this.#seen.delete(d.path);
          if (d.conflict === 'deleted') d.conflict = null; // it is back
        }
      }
    } catch { /* the next round will retry */ }
    finally {
      this.#polling = false;
    }
    if (again && !this.#timers.disposed) this.pollSoon(600);
  }

  /** The disk has a newer version: take in the lines that changed. Returns false if it should be tried again. */
  async #bringIn(d: Doc, rev: string): Promise<boolean> {
    let f: FileText;
    try { f = await api.readFile(this.runtimeId, d.path, true); } catch { return true; }
    if (this.#timers.disposed || !this.get(d.path) || d.saving) return true;
    if (f.rev !== rev) return false; // it moved on while being read
    const r = this.applyRemote?.(d.path, f) ?? { result: 'none' as const };
    if (r.result !== 'applied') {
      if (r.result === 'later') return false;
      if (r.result === 'conflict') {
        d.conflict = 'changed';
        return true;
      }
      if (d.dirty) d.conflict = 'changed';
      else { await this.reload(d.path); this.host.flash(t('editor.reloaded', { name: d.name })); }
      return true;
    }
    d.base = f.content;
    d.rev = f.rev;
    d.eol = f.eol;
    d.bom = f.bom;
    d.conflict = null;
    d.version++;
    this.host.flash(t(d.dirty ? 'editor.merged' : 'editor.applied', { name: d.name, n: r.lines }));
    return true;
  }

  /** pi just ran something that may have written files. */
  pollSoon(ms = 350) {
    if (this.#timers.disposed) return;
    this.#timers.clear(this.#soon);
    this.#soon = this.#timers.timeout(() => void this.poll(), ms);
  }

  // ── memory across reloads (which tabs, not what was typed) ──────────────
  #persist() {
    try { localStorage.setItem(this.#key, JSON.stringify({ paths: this.docs.map((d) => d.path), active: this.active })); } catch { /* private mode */ }
  }

  #restore() {
    let saved: { paths?: string[]; active?: string | null } = {};
    try { saved = JSON.parse(localStorage.getItem(this.#key) ?? '{}'); } catch { /* ignore */ }
    for (const p of saved.paths ?? []) {
      this.docs.push({ path: p, name: nameOf(p), loading: true, error: null, base: '', rev: null, eol: 'lf', bom: false, dirty: false, conflict: null, saving: false, version: 0, image: isImage(p) });
      void this.#load(p).then(() => {
        // a file that has gone since is not worth a tab
        const d = this.get(p);
        if (d?.missing) void this.close(p, false);
      });
    }
    this.active = saved.active && (saved.paths ?? []).includes(saved.active) ? saved.active : null;
  }
}
