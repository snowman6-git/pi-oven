import { api, auth, AuthError, forget, type Branched, type ModelPrefs, type OvenStatus, type UpdateOffer, type UpdateTarget } from './api';
import { Chat } from './chat.svelte';
import { limits } from './limits.svelte';
import { copyText } from './clipboard';
import { alertPerson, notifyEnabled, setNotifyEnabled } from './notify';
import { showcase } from './showcase.svelte';
import type { RuntimeInfo, SessionSummary } from './protocol';
import { t } from './i18n';
import { S } from './strings';
import { sseParser } from './sse';

type Theme = 'auto' | 'light' | 'dark';
export type InspectorTab = 'info' | 'files' | 'git' | 'point';

function load<T>(key: string, fallback: T): T {
  try { const v = localStorage.getItem(key); return v == null ? fallback : (JSON.parse(v) as T); } catch { return fallback; }
}
function save(key: string, v: unknown) {
  try { localStorage.setItem(key, JSON.stringify(v)); } catch { /* private mode */ }
}

class App {
  status = $state<'booting' | 'auth' | 'down' | 'ready'>('booting');
  /** What exactly failed on the last boot, for the down screen: the generic "unreachable" hides the real cause. */
  bootError = $state('');
  home = $state('');
  sessions = $state<SessionSummary[]>([]);
  /** Bumped when the server says these changed (another page, another device, or the server itself): what shows them
      reads them again. */
  rev = $state({ accounts: 0, settings: 0, auth: 0 });

  /** Session files pinned to the Open tab (kept by the server, so every device has the same), oldest pin first. */
  pinned = $state<string[]>([]);
  /** Models left out of the model menu and each model's starting level (Settings → Models). */
  modelPrefs = $state<ModelPrefs | null>(null);
  chats = $state<Chat[]>([]);
  currentId = $state<string | null>(null);
  error = $state<string | null>(null);
  folderPicker = $state(false);
  /** Set while the folder picker chooses where a session goes, instead of where a new one starts. */
  moveTarget = $state<SessionSummary | null>(null);
  flashText = $state<string | null>(null);
  /** A question that needs a yes/no (replaces the browser's confirm()). */
  /** Pictures from the conversation, shown large. */
  viewer = $state.raw<{ images: { mimeType: string; data: string }[]; start: number } | null>(null);
  view(images: { mimeType: string; data: string }[], start = 0) {
    if (images.length) this.viewer = { images, start };
  }
  dialog = $state<{ title: string; body?: string; items?: string[]; confirm: string; danger?: boolean; resolve: (ok: boolean) => void } | null>(null);
  /** Multi-select mode in the session list. */
  selecting = $state(false);
  picked = $state<string[]>([]);
  #flashTimer: ReturnType<typeof setTimeout> | undefined;
  settingsOpen = $state(false);
  /** The tab the settings should open on, when something opens them for a reason (the showcase badge, the Pin tab). */
  settingsTab = $state<string | null>(null);
  openSettings(tab?: string) {
    this.settingsTab = tab ?? null;
    this.settingsOpen = true;
  }
  /** The dialog for adding models and their endpoints. */
  /** The session whose branches are being looked at; works for sessions that are not open. */
  treeTarget = $state<{ path: string; cwd: string; title: string } | null>(null);
  /** Phones and small tablets: panels are drawers instead of columns. */
  narrow = $state(false);
  inspectorDrawer = $state(false);
  // (the diff tab is part of the file tab now)
  inspectorTab = $state<InspectorTab>(((t: string) => (t === 'diff' ? 'files' : t) as InspectorTab)(load<string>('pi-oven.inspector-tab', 'info')));
  inspectorW = $state(Math.min(760, Math.max(280, load('pi-oven.inspector-w', 340))));
  /** The session list folded to a strip of icons. */
  sidebarFolded = $state(load('pi-oven.sidebar-folded', false));
  /** Wider than the width where the list becomes a drawer. */
  wide = $state(true);
  foldAnim = $state(false);

  sidebarOpen = $state(false);
  inspectorOpen = $state(load('pi-oven.inspector', true));
  notifyOn = $state(notifyEnabled());
  theme = $state<Theme>(load('pi-oven.theme', 'dark'));
  /** Updates for pi and its packages (pi-updater's prompt, answered by the server), shown in the session list. */
  updates = $state<{ offer: UpdateOffer | null; running: boolean; result: { ok: boolean; output: string } | null }>({ offer: null, running: false, result: null });

  get current(): Chat | undefined {
    return this.chats.find((c) => c.runtime.id === this.currentId);
  }

  /** Chat that has this session file open, if any. */
  chatFor(sessionPath: string): Chat | undefined {
    return this.chats.find((c) => c.sessionFile === sessionPath);
  }

  async boot() {
    this.watchViewport();
    auth.captureFromHash();
    this.applyTheme();
    try {
      // the printed address's secret is traded for a session only when none is saved (or the saved one is refused)
      const secret = auth.pending;
      auth.pending = null;
      if (secret && !auth.token) await api.login(secret);
      const info = await api.info().catch(async (e) => {
        if (!(secret && e instanceof AuthError && e.why === 'wrong')) throw e;
        await api.login(secret);
        return api.info();
      });
      this.home = info.home;
      this.bootError = '';
      this.error = null;
      this.status = 'ready';
    } catch (e) {
      this.status = e instanceof AuthError ? 'auth' : 'down';
      this.bootError = e instanceof AuthError ? '' : e instanceof Error ? e.message : String(e); // shown on the down screen: what exactly failed
      if (e instanceof AuthError) this.#lastAuth = e.why;
      return;
    }
    void api.modelPrefs().then((p) => (this.modelPrefs = p)).catch(() => {});
    let runtimes: RuntimeInfo[];
    try {
      [runtimes] = await Promise.all([api.runtimes(), this.refreshSessions()]);
    } catch (e) {
      this.status = e instanceof AuthError ? 'auth' : 'down';
      this.bootError = e instanceof AuthError ? '' : e instanceof Error ? e.message : String(e);
      if (e instanceof AuthError) this.#lastAuth = e.why;
      return;
    }
    for (const r of runtimes) this.#attach(r);
    for (const c of this.chats) c.conn.afterLogin();
    this.#listen();
    void this.refreshUpdates();
    if (!this.#watchingUpdates) {
      // another device's new session may have brought news; look again when this page comes back
      this.#watchingUpdates = true;
      document.addEventListener('visibilitychange', () => { if (!document.hidden && this.status === 'ready') void this.refreshUpdates(); });
      // the server looks for a new pi-oven build on its own; pick up what it found now and then
      setInterval(() => { if (!document.hidden && this.status === 'ready') void this.refreshUpdates(); }, 15 * 60_000);
    }
    const wanted = new URLSearchParams(location.search).get('r');
    this.select(this.chats.find((c) => c.runtime.id === wanted)?.runtime.id ?? this.chats[0]?.runtime.id ?? null);
  }

  async submitToken(token: string) {
    this.status = 'booting';
    try {
      await api.login(token.trim());
    } catch (e) {
      if (e instanceof AuthError) {
        this.status = 'auth';
        this.error = e.why === 'locked' ? 'locked' : 'wrong';
      } else {
        this.status = 'down';
        this.bootError = e instanceof Error ? e.message : String(e);
      }
      return;
    }
    await this.boot();
    if ((this.status as string) === 'auth') this.error = this.#lastAuth === 'locked' ? 'locked' : 'wrong';
  }

  async refreshSessions() {
    void api.pins().then((p) => (this.pinned = p), () => {}); // pins changed on another device come with the list
    try { this.sessions = await api.sessions(); } catch (e) { this.#fail(e); }
  }

  async togglePin(path: string) {
    try { this.pinned = await api.setPin(path, !this.pinned.includes(path)); } catch { this.flash(t('sidebar.pinFailed')); }
  }

  /** `chat`'s place in the list goes to the runtime `rt` (pi started again). The list may have it already: the server's
      change event can come before the answer that started it. */
  #replace(chat: Chat, rt: RuntimeInfo): Chat {
    const draftText = chat.draftText;
    const draftImages = chat.draftImages;
    const gitCommitMsg = chat.gitCommitMsg;
    chat.dispose();
    const next = this.chats.find((c) => c.runtime.id === rt.id) ?? new Chat(rt, this.#host());
    if (!next.draftText && draftText) next.draftText = draftText;
    if (!next.draftImages.length && draftImages.length) next.draftImages = draftImages;
    if (!next.gitCommitMsg && gitCommitMsg) next.gitCommitMsg = gitCommitMsg;
    const list = this.chats.filter((c) => c !== next);
    const at = list.indexOf(chat);
    list.splice(at >= 0 ? at : list.length, at >= 0 ? 1 : 0, next);
    this.chats = list;
    return next;
  }

  /** The open list as the server has it: runtimes opened on another device come in (not selected), ones closed there
      (or whose pi is gone) go, except the one on screen, which keeps its "pi has exited" and reopen button. */
  #syncTimer: ReturnType<typeof setTimeout> | undefined;
  #syncRuntimesSoon() {
    clearTimeout(this.#syncTimer);
    // a little later: this page's own open/restart answers land first and place their chat themselves
    this.#syncTimer = setTimeout(async () => {
      const list = await api.runtimes().catch(() => null);
      if (!list || this.status !== 'ready') return;
      for (const r of list) if (!this.#closed.has(r.id)) this.#attach(r);
      // (a file being edited in it is not thrown away: that one stays too)
      const gone = this.chats.filter((c) => c.runtime.id !== this.currentId && c.editors.dirtyCount === 0 && !list.some((r) => r.id === c.runtime.id));
      if (gone.length) {
        for (const c of gone) c.dispose();
        this.chats = this.chats.filter((c) => !gone.includes(c));
        void this.refreshSessions();
      }
    }, 600);
  }
  /** Runtimes this page closed: a list read before the server dropped them must not bring them back. */
  #closed = new Set<string>();

  // ── the server's change events (`/api/events`) ──────────────────────────
  #events: AbortController | null = null;
  #heard = 0;
  #stopEvents() {
    this.#events?.abort();
    this.#events = null;
  }
  #listen() {
    if (this.#events) return;
    const ctl = new AbortController();
    this.#events = ctl;
    this.#heard = Date.now();
    void this.#stream(ctl);
  }
  /** Reads `/api/events` with fetch (a header carries the token) and starts again, after a wait that grows from 1 s to
      30 s, whenever it ends, until `ctl` is aborted or the server refuses the login. */
  async #stream(ctl: AbortController) {
    let first = true;
    let retry = 0;
    while (!ctl.signal.aborted) {
      // one try: given up when the whole stream is, or when it has gone quiet (a link that died without telling)
      const one = new AbortController();
      const stop = () => one.abort();
      ctl.signal.addEventListener('abort', stop);
      this.#heard = Date.now();
      const watch = setInterval(() => { if (Date.now() - this.#heard > 40_000) one.abort(); }, 5000);
      try {
        const sent = auth.token;
        const res = await api.eventsStream(one.signal);
        if (res.status === 401) {
          forget(sent);
          if (this.#events === ctl) this.#events = null;
          this.#lastAuth = 'wrong';
          this.status = 'auth';
          return;
        }
        if (!res.ok || !res.body) throw new Error(String(res.status));
        this.#heard = Date.now();
        retry = 0;
        // back after a gap: whatever changed meanwhile was not heard
        if (!first) this.#changed('all');
        first = false;
        const feed = sseParser();
        const dec = new TextDecoder();
        const reader = res.body.getReader();
        for (;;) {
          const { done, value } = await reader.read();
          if (done) break;
          this.#heard = Date.now();
          for (const data of feed(dec.decode(value, { stream: true }))) {
            try { this.#changed(JSON.parse(data).type); } catch { /* not ours */ }
          }
        }
      } catch { /* dropped or aborted: look below */ } finally {
        clearInterval(watch);
        ctl.signal.removeEventListener('abort', stop);
      }
      if (ctl.signal.aborted) return;
      await new Promise<void>((resolve) => {
        const timer = setTimeout(() => { ctl.signal.removeEventListener('abort', done); resolve(); }, Math.min(30_000, 1000 * 2 ** retry++));
        const done = () => { clearTimeout(timer); resolve(); };
        ctl.signal.addEventListener('abort', done, { once: true });
      });
    }
  }
  /** The server pings every 15 s; a stream silent for longer or after a background sleep may be dead: start a new one. */
  wakeEvents(_awayMs = 0) {
    if (this.status !== 'ready') return;
    // Server pings every 15 s: if the stream was heard from within 40 s it is still healthy.
    if (this.#events && Date.now() - this.#heard < 40_000) return;
    this.#events?.abort();
    this.#events = null;
    this.#listen();
    this.#changed('all');
  }
  #changed(kind: string) {
    const all = kind === 'all';
    if (all || kind === 'accounts') this.rev.accounts++;
    if (all || kind === 'accounts' || kind === 'limits') void limits.refresh(false);
    if (all || kind === 'sessions') {
      this.refreshSessionsSoon();
      this.#syncRuntimesSoon();
    }
    if (all || kind === 'models') {
      void api.modelPrefs().then((p) => (this.modelPrefs = p)).catch(() => {});
      for (const c of this.chats) void c.refreshModels();
    }
    if (all || kind === 'settings') this.rev.settings++;
    if (all || kind === 'auth') this.rev.auth++;
    if (all || kind === 'updates') void this.refreshUpdates();
  }

  #attach(r: RuntimeInfo): Chat {
    const existing = this.chats.find((c) => c.runtime.id === r.id);
    if (existing) return existing;
    const chat = new Chat(r, this.#host());
    this.chats.push(chat);
    return chat;
  }

  /** What a session needs from the app around it. */
  #host() {
    return {
      changed: () => void this.refreshSessionsSoon(),
      gone: (c: Chat) => void this.reopenChat(c, true),
      exited: (c: Chat) => this.#followRestart(c),
      updates: () => void this.refreshUpdates(),
      notify: (c: Chat, kind: 'done' | 'ask') => this.#attention(c, kind),
      flash: (t: string) => this.flash(t),
      ask: (o: Parameters<App['ask']>[0]) => this.ask(o),
      auth: (why: 'wrong' | 'locked') => { this.#lastAuth = why; this.#stopEvents(); this.status = 'auth'; },
    };
  }

  ask(opts: { title: string; body?: string; items?: string[]; confirm: string; danger?: boolean }): Promise<boolean> {
    this.dialog?.resolve(false);
    return new Promise((resolve) => {
      this.dialog = { ...opts, resolve: (ok) => { this.dialog = null; resolve(ok); } };
    });
  }

  /** Sessions that are open in a tab belong to a running pi; close those first. */
  /** Every saved session can go; an open one is closed first. */
  canDelete(_s: SessionSummary) {
    return true;
  }

  startSelect(first?: SessionSummary) {
    this.selecting = true;
    this.picked = first && this.canDelete(first) ? [first.path] : [];
  }

  stopSelect() {
    this.selecting = false;
    this.picked = [];
  }

  togglePick(s: SessionSummary) {
    if (!this.canDelete(s)) return;
    this.picked = this.picked.includes(s.path) ? this.picked.filter((p) => p !== s.path) : [...this.picked, s.path];
  }

  pickMany(list: SessionSummary[], on: boolean) {
    const paths = list.filter((s) => this.canDelete(s)).map((s) => s.path);
    this.picked = on ? [...new Set([...this.picked, ...paths])] : this.picked.filter((p) => !paths.includes(p));
  }

  /** Ask once, then delete. Used for one session and for a checked selection alike. */
  async deleteSessions(list: SessionSummary[]) {
    const doomed = list.filter((s) => this.canDelete(s));
    if (!doomed.length) return;
    const titles = doomed.map((s) => s.name || s.preview || S.untitled);
    const open = doomed.flatMap((s) => this.chatFor(s.path) ?? []);
    const dirty = open.flatMap((c) => c.editors.docs.filter((d) => d.dirty).map((d) => d.path));
    if (dirty.length) {
      const go = await this.ask({ title: t('appmsg.unsavedTitle'), body: t('appmsg.unsavedBody'), items: dirty, confirm: t('editor.discard'), danger: true });
      if (!go) return;
    }
    const ok = await this.ask({
      title: doomed.length === 1 ? t('appmsg.delOne') : t('appmsg.delMany', { n: doomed.length }),
      body: open.length ? `${t('appmsg.delBody')} ${t(open.some((c) => c.running) ? 'appmsg.delOpenRunning' : 'appmsg.delOpen', { n: open.length })}` : t('appmsg.delBody'),
      items: titles,
      confirm: doomed.length === 1 ? t('appmsg.del') : t('appmsg.delN', { n: doomed.length }),
      danger: true,
    });
    if (!ok) return;

    // this page lets go of the open ones; the server stops their pi before it deletes the file
    for (const chat of open) {
      this.#closed.add(chat.runtime.id);
      chat.dispose();
      this.chats = this.chats.filter((c) => c !== chat);
    }
    if (open.some((c) => c.runtime.id === this.currentId)) this.select(this.chats[0]?.runtime.id ?? null);
    const results = await Promise.allSettled(doomed.map((s) => api.deleteSession(s.path, true)));
    this.#dropClosed(results.flatMap((r) => (r.status === 'fulfilled' ? r.value?.closed ?? [] : [])));
    const gone = new Set(doomed.filter((_, i) => results[i].status === 'fulfilled').map((s) => s.path));
    this.sessions = this.sessions.filter((s) => !gone.has(s.path));
    this.picked = this.picked.filter((p) => !gone.has(p));
    const failed = doomed.length - gone.size;
    if (failed) this.error = t('appmsg.delFailedN', { n: failed });
    this.flash(failed ? t('appmsg.delPartial', { ok: gone.size, failed }) : t('appmsg.deleted', { n: gone.size }));
    if (this.selecting && (failed === 0 || this.picked.length === 0)) this.stopSelect();
  }

  /** Delete an open chat that has no row from disk: its file if pi has one, else there is nothing to delete but itself. */
  async deleteChat(chat: Chat) {
    const file = chat.sessionFile;
    if (file) {
      const s: SessionSummary = { path: file, id: '', cwd: chat.runtime.cwd, name: chat.title || null, preview: null, modified: Date.now(), turns: 0 };
      return this.deleteSessions([s]);
    }
    const ok = await this.ask({ title: t('appmsg.delOne'), body: t('appmsg.delBody'), items: [chat.title || S.newSession], confirm: t('appmsg.del'), danger: true });
    if (ok) await this.closeChat(chat);
  }

  /** The server stopped these runtimes to delete their session: a chat this page still has for one is gone too. */
  #dropClosed(ids: string[]) {
    const left = this.chats.filter((c) => ids.includes(c.runtime.id));
    if (!left.length) return;
    for (const chat of left) {
      chat.dispose();
      this.#closed.add(chat.runtime.id);
    }
    this.chats = this.chats.filter((c) => !left.includes(c));
    if (left.some((c) => c.runtime.id === this.currentId)) this.select(this.chats[0]?.runtime.id ?? null);
  }

  flash(text: string) {
    this.flashText = text;
    clearTimeout(this.#flashTimer);
    this.#flashTimer = setTimeout(() => (this.flashText = null), 1800);
  }

  async copy(text: string, what?: string) {
    this.flash((await copyText(text)) ? what ?? t('appmsg.copied') : t('appmsg.copyFailed'));
  }

  /** Looking right at it? Then nothing to announce. */
  #attention(chat: Chat, kind: 'done' | 'ask') {
    const watching = !document.hidden && document.hasFocus() && this.currentId === chat.runtime.id;
    if (watching) return;
    chat.unseen = true;
    const label = (chat.title ? showcase.tip('titles', chat.title) : showcase.tip('paths', chat.runtime.cwd)) ?? '';
    alertPerson(kind, label, () => this.select(chat.runtime.id));
  }

  get unseenCount() {
    return this.chats.filter((c) => c.unseen).length;
  }

  toggleNotify() {
    this.notifyOn = !this.notifyOn;
    setNotifyEnabled(this.notifyOn);
  }

  #sessionsTimer: ReturnType<typeof setTimeout> | undefined;
  refreshSessionsSoon() {
    clearTimeout(this.#sessionsTimer);
    this.#sessionsTimer = setTimeout(() => void this.refreshSessions(), 800);
  }

  select(id: string | null) {
    this.currentId = id;
    this.inspectorDrawer = false;
    const c = this.chats.find((x) => x.runtime.id === id);
    if (c) c.unseen = false;
    this.sidebarOpen = false;
    const url = new URL(location.href);
    if (id) url.searchParams.set('r', id);
    else url.searchParams.delete('r');
    history.replaceState(null, '', url);
  }

  /** `/reload`: pi has no in-process reload over RPC, so restart it on the same session. */
  async restartChat(chat: Chat) {
    try {
      const rt = await api.restartRuntime(chat.runtime.id, chat.sessionFile);
      this.#replace(chat, rt);
      this.select(rt.id);
    } catch (e) { this.#fail(e); }
  }

  #watchingUpdates = false;

  async refreshUpdates() {
    try {
      const s = await api.updates();
      this.updates.offer = s.offer;
      this.updates.running = s.running;
    } catch { /* an older server has no /api/update */ }
    try { this.oven = await api.ovenStatus(); } catch { /* an older server cannot update itself */ }
  }

  /** The newest pi-oven build the server knows of (its own background check). */
  oven = $state<OvenStatus | null>(null);
  /** A pi/package update whose card was closed: hidden until the offer changes (a newer pi, other packages). */
  piDismissed = $state<string | null>(load<string | null>('pi-oven.pi-dismissed', null));
  get piOfferKey() {
    const o = this.updates.offer;
    return o ? JSON.stringify([o.pi?.[1] ?? null, [...o.extensions].sort()]) : null;
  }
  dismissPi() {
    this.piDismissed = this.piOfferKey;
    save('pi-oven.pi-dismissed', this.piDismissed);
  }

  /** A build whose notice was closed: not shown again until a newer one. */
  ovenDismissed = $state<string | null>(load<string | null>('pi-oven.oven-dismissed', null));
  dismissOven() {
    this.ovenDismissed = this.oven?.latest ?? null;
    save('pi-oven.oven-dismissed', this.ovenDismissed);
  }
  get ovenNotice() {
    const o = this.oven;
    return this.ovenPhase !== 'idle' || (!!o?.available && o.latest !== this.ovenDismissed);
  }
  ovenPhase = $state<'idle' | 'applying' | 'restarting' | 'failed'>('idle');
  ovenError = $state('');

  /** Replace pi-oven with the newest release and restart it (same arguments); the page reloads when it is back. */
  async ovenUpdate(confirm = true) {
    if (this.ovenPhase === 'applying' || this.ovenPhase === 'restarting') return;
    const o = this.oven;
    if (confirm) {
      const ok = await this.ask({ title: t('oven.askTitle'), body: t('oven.askBody'), items: o?.latest ? [`${o.current ?? '?'} → ${o.latest}`] : [], confirm: t('oven.apply') });
      if (!ok) return;
    }
    this.ovenPhase = 'applying';
    this.ovenError = '';
    const before = (await api.info().catch(() => null))?.build ?? null;
    let want: string;
    try { want = (await api.ovenApply()).latest; }
    catch (e) { this.ovenError = e instanceof Error ? e.message : String(e); this.ovenPhase = 'failed'; return; }
    this.ovenPhase = 'restarting';
    // a restart takes well under a second: a different build answering is the sign (an older release says none)
    const end = Date.now() + 90_000;
    while (Date.now() < end) {
      await new Promise((r) => setTimeout(r, 700));
      const now = await api.info().catch(() => null);
      if (now && (now.build === want || (now.build ?? null) !== before)) { location.reload(); return; }
    }
    this.ovenError = t('oven.notBack');
    this.ovenPhase = 'failed';
  }

  /** Runs `pi update` on the server. Open sessions keep the old pi until they are restarted. */
  async runUpdate(target: UpdateTarget) {
    if (this.updates.running) return;
    this.updates.running = true;
    this.updates.result = null;
    try {
      const r = await api.runUpdate(target);
      this.updates.result = { ok: r.ok, output: r.output };
    } catch (e) {
      this.updates.result = { ok: false, output: e instanceof Error ? e.message : String(e) };
    } finally {
      this.updates.running = false;
      await this.refreshUpdates();
    }
  }

  /** After an update: start pi again in every open session that is not working right now. */
  async restartIdle() {
    const idle = this.chats.filter((c) => !c.running && c.link !== 'exited');
    let failed = 0;
    for (const chat of idle) {
      try {
        const wasCurrent = this.currentId === chat.runtime.id;
        const rt = await api.restartRuntime(chat.runtime.id, chat.sessionFile);
        this.#replace(chat, rt);
        if (wasCurrent) this.select(rt.id);
      } catch { failed++; }
    }
    const busy = this.chats.length - idle.length;
    this.updates.result = null;
    this.flash(failed ? t('appmsg.restartFailed', { n: failed }) : busy ? t('appmsg.restartBusy', { n: busy }) : t('appmsg.restarted'));
  }

  /** A pi that ended because some device restarted it (/reload, "restart sessions" after an update) has a successor on
      the same session file: switch this tab to it instead of leaving it on "pi has exited". A pi that was closed or
      crashed has none, and the tab stays as it is with its "reopen" button. */
  #followRestart(chat: Chat) {
    const file = chat.sessionFile;
    if (!file) return;
    for (const wait of [800, 2500, 6000]) {
      setTimeout(async () => {
        if (!this.chats.includes(chat) || chat.link !== 'exited') return; // closed, or already followed
        const list = await api.runtimes().catch(() => []);
        if (list.some((r) => r.sessionPath === file && r.id !== chat.runtime.id)) await this.reopenChat(chat, true);
      }, wait);
    }
  }

  #reopening = new WeakSet<Chat>();

  /** A session whose pi has ended (or that a restarted server no longer knows): start pi again on the same session
      file, in the same place in the list. A session never saved has no file: its folder is opened fresh. */
  async reopenChat(chat: Chat, quiet = false) {
    if (!this.chats.includes(chat) || this.#reopening.has(chat)) return;
    this.#reopening.add(chat);
    try {
      const rt = await api.openRuntime({ cwd: chat.runtime.cwd, sessionPath: chat.sessionFile });
      if (!this.chats.includes(chat)) return; // closed meanwhile
      const wasCurrent = this.currentId === chat.runtime.id;
      this.#replace(chat, rt);
      if (wasCurrent) this.select(rt.id);
      if (!quiet) this.flash(t('appmsg.reopened'));
    } catch (e) {
      if (quiet) return; // the button stays there to try again
      this.flash(t('appmsg.reopenFailed', { err: e instanceof Error ? e.message : String(e) }));
    } finally {
      this.#reopening.delete(chat);
    }
  }

  async openFolder(cwd: string) {
    try {
      const rt = await api.openRuntime({ cwd });
      this.select(this.#attach(rt).runtime.id);
    } catch (e) { this.#fail(e); }
  }

  async openSession(s: SessionSummary) {
    const open = this.chatFor(s.path);
    if (open) return this.select(open.runtime.id);
    try {
      const rt = await api.openRuntime({ cwd: s.cwd, sessionPath: s.path });
      this.select(this.#attach(rt).runtime.id);
    } catch (e) { this.#fail(e); }
  }

  /** Pick a folder for this session (the picker calls `moveSession` with it). */
  startMove(s: SessionSummary) {
    // a run in flight would still be writing to the original while it is copied
    if (this.chatFor(s.path)?.running) return this.flash(t('appmsg.moveBusy'));
    this.moveTarget = s;
    this.folderPicker = true;
  }

  /** Copy the session into `cwd`, open the copy, then ask whether the original should go. */
  async moveSession(s: SessionSummary, cwd: string) {
    let b: Branched;
    try {
      b = await api.moveSession(s.path, cwd);
    } catch (e) { return this.#fail(e); }
    try {
      const rt = await api.openRuntime({ cwd: b.cwd, sessionPath: b.path });
      const chat = this.#attach(rt);
      this.select(chat.runtime.id);
      // The history still names the old folder; say so before the model works from it.
      chat.prefill = { text: t('appmsg.movedNote', { from: s.cwd, to: b.cwd }), n: Date.now() };
    } catch (e) { this.#fail(e); }
    void this.refreshSessions();
    const title = s.name || s.preview || S.untitled;
    const drop = await this.ask({ title: t('appmsg.moveDelTitle'), body: t('appmsg.moveDelBody', { folder: s.cwd }), items: [title], confirm: t('appmsg.del'), danger: true });
    if (!drop) return this.flash(t('appmsg.moved'));
    const open = this.chatFor(s.path);
    if (open) {
      open.dispose();
      this.chats = this.chats.filter((c) => c !== open);
    }
    try {
      this.#dropClosed((await api.deleteSession(s.path, true))?.closed ?? []);
      this.sessions = this.sessions.filter((x) => x.path !== s.path);
      this.flash(t('appmsg.movedDeleted'));
    } catch (e) { this.#fail(e); }
  }

  /** Open the session file a branch just created, and put the message to rewrite in its composer. */
  async openBranch(b: Branched) {
    try {
      const rt = await api.openRuntime({ cwd: b.cwd, sessionPath: b.path });
      const chat = this.#attach(rt);
      this.select(chat.runtime.id);
      if (b.text != null) chat.prefill = { text: b.text, n: Date.now() };
      void this.refreshSessions();
    } catch (e) { this.#fail(e); }
  }

  async closeChat(chat: Chat) {
    if (chat.editors.dirtyCount > 0) {
      const ok = await this.ask({ title: t('appmsg.unsavedTitle'), body: t('appmsg.unsavedBody'), items: chat.editors.docs.filter((d) => d.dirty).map((d) => d.path), confirm: t('editor.discard'), danger: true });
      if (!ok) return;
    }
    chat.dispose();
    this.chats = this.chats.filter((c) => c !== chat);
    this.#closed.add(chat.runtime.id);
    await api.closeRuntime(chat.runtime.id).catch(() => {});
    if (this.currentId === chat.runtime.id) this.select(this.chats[0]?.runtime.id ?? null);
    void this.refreshSessions();
  }

  /** The list as an icon strip: only where it is a column, never as the phone drawer. */
  get rail() {
    return this.wide && this.sidebarFolded;
  }

  toggleSidebarFold() {
    this.sidebarFolded = !this.sidebarFolded;
    save('pi-oven.sidebar-folded', this.sidebarFolded);
    if (this.sidebarFolded) this.stopSelect();
    this.foldAnim = true;
    setTimeout(() => (this.foldAnim = false), 260);
  }

  setInspectorTab(t: InspectorTab) {
    this.inspectorTab = t;
    save('pi-oven.inspector-tab', t);
  }

  /** Show the right panel on a given tab (from a menu item, for instance). */
  openInspector(t: InspectorTab) {
    this.setInspectorTab(t);
    if (this.narrow) this.inspectorDrawer = true;
    else if (!this.inspectorOpen) {
      this.inspectorOpen = true;
      save('pi-oven.inspector', true);
    }
  }

  setInspectorWidth(w: number, persist = false) {
    this.inspectorW = Math.min(760, Math.max(280, Math.round(w)));
    if (persist) save('pi-oven.inspector-w', this.inspectorW);
  }

  get showInspector() {
    return this.narrow ? this.inspectorDrawer : this.inspectorOpen;
  }

  toggleInspector() {
    if (this.narrow) {
      this.inspectorDrawer = !this.inspectorDrawer;
      return;
    }
    this.inspectorOpen = !this.inspectorOpen;
    save('pi-oven.inspector', this.inspectorOpen);
  }

  #watchingViewport = false;

  watchViewport() {
    if (this.#watchingViewport) return;
    this.#watchingViewport = true;
    const mq = window.matchMedia('(max-width: 1100px)');
    const sync = () => {
      this.narrow = mq.matches;
      if (!mq.matches) this.inspectorDrawer = false;
    };
    sync();
    mq.addEventListener('change', sync);
    const wq = window.matchMedia('(min-width: 901px)');
    const syncWide = () => (this.wide = wq.matches);
    syncWide();
    wq.addEventListener('change', syncWide);
  }

  setTheme(t: Theme) {
    this.theme = t;
    save('pi-oven.theme', t);
    this.applyTheme();
  }

  cycleTheme() {
    this.theme = this.theme === 'dark' ? 'light' : this.theme === 'light' ? 'auto' : 'dark';
    save('pi-oven.theme', this.theme);
    this.applyTheme();
  }

  applyTheme() {
    const el = document.documentElement;
    el.setAttribute('data-theme', this.theme);
  }

  #lastAuth: 'wrong' | 'locked' = 'wrong';

  #fail(e: unknown) {
    if (e instanceof AuthError) { this.#lastAuth = e.why; this.#stopEvents(); this.status = 'auth'; }
    else this.error = (e as Error).message === 'network' ? t('appmsg.network') : (e as Error).message;
  }
}

export const app = new App();

// Coming back to the tab counts as having seen the current session.
window.addEventListener('focus', () => {
  const c = app.current;
  if (c) c.unseen = false;
});

// Back from the background (a phone puts a page to sleep and its connections with it), or the network is back:
// prioritize the visible session immediately, then stagger background sessions so mobile radios aren't saturated.
let hiddenAt = 0;
const wake = () => {
  if (document.hidden) {
    hiddenAt = Date.now();
    return;
  }
  const awayMs = hiddenAt ? Date.now() - hiddenAt : 0;
  hiddenAt = 0;
  const cur = app.current;
  if (cur) cur.conn.nudge(awayMs);
  app.wakeEvents(awayMs);
  let i = 0;
  for (const c of app.chats) {
    if (c === cur) continue;
    const delay = 150 * ++i;
    setTimeout(() => { if (!document.hidden && app.chats.includes(c)) c.conn.nudge(awayMs); }, delay);
  }
};
document.addEventListener('visibilitychange', wake);
window.addEventListener('pageshow', wake);
window.addEventListener('online', wake);
