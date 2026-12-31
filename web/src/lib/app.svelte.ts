import { api, auth, AuthError, setAuthHandler, type Branched, type ModelPrefs, type OvenStatus, type UpdateTarget } from './api';
import { Chat } from './chat.svelte';
import { EventsHub } from './events';
import { LayoutState, type InspectorTab, type Theme } from './layout.svelte';
import { limits } from './limits.svelte';
import { overlays } from './overlays.svelte';
import { serverUrl } from './settings.svelte';
import { copyText } from './clipboard';
import { alertPerson, notifyEnabled, setNotifyEnabled } from './notify';
import { showcase } from './showcase.svelte';
import { UpdatesController } from './updates.svelte';
import type { ModelInfo, RuntimeInfo, SessionSummary } from './protocol';
import { t } from './i18n';
import { S } from './strings';

export type { InspectorTab };

class App {
  status = $state<'booting' | 'auth' | 'down' | 'ready'>('booting');
  /** What exactly failed on the last boot, for the down screen: the generic "unreachable" hides the real cause. */
  bootError = $state('');
  home = $state('');
  sessions = $state<SessionSummary[]>([]);
  /** Bumped when the server says these changed (another page, another device, or the server itself). */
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
  /** Pictures from the conversation, shown large. */
  viewer = $state.raw<{ images: { mimeType: string; data: string }[]; start: number } | null>(null);
  /** A question that needs a yes/no (replaces the browser's confirm()). */
  dialog = $state<{ title: string; body?: string; items?: string[]; confirm: string; danger?: boolean; resolve: (ok: boolean) => void } | null>(null);
  /** Multi-select mode in the session list. */
  selecting = $state(false);
  picked = $state<string[]>([]);
  settingsOpen = $state(false);
  /** The tab the settings should open on, when something opens them for a reason (the showcase badge, the Pin tab). */
  settingsTab = $state<string | null>(null);
  /** The session whose branches are being looked at; works for sessions that are not open. */
  treeTarget = $state<{ path: string; cwd: string; title: string } | null>(null);
  notifyOn = $state(notifyEnabled());

  #layout = new LayoutState(() => this.stopSelect());
  #updates = new UpdatesController({
    isReady: () => this.status === 'ready',
    ask: (opts) => this.ask(opts),
  });
  #flashTimer: ReturnType<typeof setTimeout> | undefined;
  #syncTimer: ReturnType<typeof setTimeout> | undefined;
  #sessionsTimer: ReturnType<typeof setTimeout> | undefined;
  #followTimers = new Map<Chat, ReturnType<typeof setTimeout>>();
  #bootedServer: string | null = null;
  #authRequired = true;
  #moving = false;
  #lastAuth: 'wrong' | 'locked' = 'wrong';
  /** Runtimes this page closed: a list read before the server dropped them must not bring them back. */
  #closed = new Set<string>();
  #reopening = new WeakSet<Chat>();

  // ── layout & theme surface (delegated to LayoutState) ────────────────────
  get narrow() { return this.#layout.narrow; }
  set narrow(v: boolean) { this.#layout.narrow = v; }
  get inspectorDrawer() { return this.#layout.inspectorDrawer; }
  set inspectorDrawer(v: boolean) { this.#layout.inspectorDrawer = v; }
  get inspectorTab() { return this.#layout.inspectorTab; }
  set inspectorTab(v: InspectorTab) { this.#layout.inspectorTab = v; }
  get inspectorW() { return this.#layout.inspectorW; }
  set inspectorW(v: number) { this.#layout.inspectorW = v; }
  get sidebarFolded() { return this.#layout.sidebarFolded; }
  set sidebarFolded(v: boolean) { this.#layout.sidebarFolded = v; }
  get wide() { return this.#layout.wide; }
  set wide(v: boolean) { this.#layout.wide = v; }
  get foldAnim() { return this.#layout.foldAnim; }
  set foldAnim(v: boolean) { this.#layout.foldAnim = v; }
  get sidebarOpen() { return this.#layout.sidebarOpen; }
  set sidebarOpen(v: boolean) { this.#layout.sidebarOpen = v; }
  get inspectorOpen() { return this.#layout.inspectorOpen; }
  set inspectorOpen(v: boolean) { this.#layout.inspectorOpen = v; }
  get theme() { return this.#layout.theme; }
  set theme(v: Theme) { this.#layout.theme = v; }
  get rail() { return this.#layout.rail; }
  get showInspector() { return this.#layout.showInspector; }

  toggleSidebarFold() { this.#layout.toggleSidebarFold(); }
  setInspectorTab(tab: InspectorTab) { this.#layout.setInspectorTab(tab); }
  openInspector(tab: InspectorTab) { this.#layout.openInspector(tab); }
  setInspectorWidth(w: number, persist = false) { this.#layout.setInspectorWidth(w, persist); }
  toggleInspector() { this.#layout.toggleInspector(); }
  watchViewport() { this.#layout.watchViewport(); }
  setTheme(theme: Theme) { this.#layout.setTheme(theme); }
  applyTheme() { this.#layout.applyTheme(); }

  // ── update surface (delegated to UpdatesController) ──────────────────────
  get updates() { return this.#updates.updates; }
  get oven() { return this.#updates.oven; }
  set oven(v: OvenStatus | null) { this.#updates.oven = v; }
  get piDismissed() { return this.#updates.piDismissed; }
  set piDismissed(v: string | null) { this.#updates.piDismissed = v; }
  get piOfferKey() { return this.#updates.piOfferKey; }
  dismissPi() { this.#updates.dismissPi(); }
  get ovenDismissed() { return this.#updates.ovenDismissed; }
  set ovenDismissed(v: string | null) { this.#updates.ovenDismissed = v; }
  dismissOven() { this.#updates.dismissOven(); }
  get ovenNotice() { return this.#updates.ovenNotice; }
  get ovenPhase() { return this.#updates.ovenPhase; }
  set ovenPhase(v: 'idle' | 'applying' | 'restarting' | 'failed') { this.#updates.ovenPhase = v; }
  get ovenError() { return this.#updates.ovenError; }
  set ovenError(v: string) { this.#updates.ovenError = v; }

  refreshUpdates() { return this.#updates.refresh(); }
  ovenUpdate(confirm = true) { return this.#updates.ovenUpdate(confirm); }
  runUpdate(target: UpdateTarget) { return this.#updates.runUpdate(target); }

  view(images: { mimeType: string; data: string }[], start = 0) {
    if (images.length) this.viewer = { images, start };
  }

  openSettings(tab?: string) {
    this.settingsTab = tab ?? null;
    this.settingsOpen = true;
  }

  get current(): Chat | undefined {
    return this.chats.find((c) => c.runtime.id === this.currentId);
  }

  /** Deduplicated union of models reported by open sessions (shared by Settings → Models & Accounts). */
  get allModels(): ModelInfo[] {
    const cur = this.current;
    const sources = cur ? [cur, ...this.chats.filter((c) => c !== cur)] : this.chats;
    const seen = new Set<string>();
    const out: ModelInfo[] = [];
    for (const c of sources) {
      for (const m of c.models) {
        const k = `${m.provider}/${m.id}`;
        if (!seen.has(k)) { seen.add(k); out.push(m); }
      }
    }
    return out;
  }

  /** Chat that has this session file open, if any. */
  chatFor(sessionPath: string): Chat | undefined {
    return this.chats.find((c) => c.sessionFile === sessionPath);
  }

  async boot() {
    this.watchViewport();
    auth.captureFromHash();
    this.applyTheme();
    const targetServer = serverUrl.value;
    // Switching servers disposes all sessions attached to the previous server cleanly.
    if (this.#bootedServer !== null && this.#bootedServer !== targetServer) {
      this.#stopEvents();
      this.#clearFollowTimers();
      for (const c of this.chats) c.dispose();
      this.chats = [];
      this.sessions = [];
      this.currentId = null;
      this.#closed.clear();
    }
    this.#bootedServer = targetServer;
    let runtimes: RuntimeInfo[];
    try {
      // The printed address's secret is traded for a session only when none is saved (or the saved one is refused).
      const secret = auth.pending;
      auth.pending = null;
      if (secret && !auth.token) await api.login(secret);
      const info = await api.info().catch(async (e) => {
        if (!(secret && e instanceof AuthError && e.why === 'wrong')) throw e;
        await api.login(secret);
        return api.info();
      });
      this.home = info.home;
      this.#authRequired = info.authRequired !== false;
      [runtimes] = await Promise.all([api.runtimes(), this.refreshSessions()]);
      this.bootError = '';
      this.error = null;
      this.status = 'ready';
    } catch (e) {
      this.status = e instanceof AuthError ? 'auth' : 'down';
      this.bootError = e instanceof AuthError ? '' : e instanceof Error ? e.message : String(e);
      if (e instanceof AuthError) this.#lastAuth = e.why;
      return;
    }
    void api.modelPrefs().then((p) => (this.modelPrefs = p)).catch(() => {});
    for (const r of runtimes) this.#attach(r);
    for (const c of this.chats) c.conn.afterLogin();
    this.#listen();
    void this.refreshUpdates();
    this.#updates.watch();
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
    void api.pins().then((p) => (this.pinned = p), () => {});
    try { this.sessions = await api.sessions(); } catch (e) { this.#fail(e); }
  }

  async togglePin(path: string) {
    try { this.pinned = await api.setPin(path, !this.pinned.includes(path)); } catch { this.flash(t('sidebar.pinFailed')); }
  }

  /** `chat`'s place in the list goes to the runtime `rt` (pi started again). */
  #replace(chat: Chat, rt: RuntimeInfo): Chat {
    this.#cancelFollow(chat);
    const draftText = chat.draftText;
    const draftImages = chat.draftImages;
    const gitCommitMsg = chat.gitCommitMsg;
    chat.dispose();
    const next = this.chats.find((c) => c.runtime.id === rt.id) ?? new Chat(rt, this.#host(rt.id));
    if (!next.draftText && draftText) next.draftText = draftText;
    if (!next.draftImages.length && draftImages.length) next.draftImages = draftImages;
    if (!next.gitCommitMsg && gitCommitMsg) next.gitCommitMsg = gitCommitMsg;
    const list = this.chats.filter((c) => c !== next);
    const at = list.indexOf(chat);
    list.splice(at >= 0 ? at : list.length, at >= 0 ? 1 : 0, next);
    this.chats = list;
    return next;
  }

  /** Sync open runtimes against the server: attach ones opened elsewhere, drop ones closed elsewhere (except active or dirty). */
  #syncRuntimesSoon() {
    clearTimeout(this.#syncTimer);
    this.#syncTimer = setTimeout(async () => {
      const list = await api.runtimes().catch(() => null);
      if (!list || this.status !== 'ready') return;
      for (const r of list) if (!this.#closed.has(r.id)) this.#attach(r);
      const gone = this.chats.filter((c) => c.runtime.id !== this.currentId && c.editors.dirtyCount === 0 && !list.some((r) => r.id === c.runtime.id));
      if (gone.length) {
        for (const c of gone) { this.#cancelFollow(c); c.dispose(); }
        this.chats = this.chats.filter((c) => !gone.includes(c));
        void this.refreshSessions();
      }
    }, 600);
  }

  // ── the server's change events (`/api/events`), shared across same-origin tabs ──
  #eventsHub = new EventsHub({
    onEvent: (kind) => this.#changed(kind),
    onAuthLost: () => {
      this.#lastAuth = 'wrong';
      this.status = 'auth';
    },
  });
  #stopEvents() { this.#eventsHub.stop(); }
  #listen() { this.#eventsHub.start(); }

  /** The server pings every 15 s; a stream silent for longer, after sleep, or across a network handoff may be dead. */
  wakeEvents(awayMs = 0, force = false) {
    if (this.status !== 'ready') return;
    this.#eventsHub.wake(awayMs, force);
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
    const chat = new Chat(r, this.#host(r.id));
    this.chats.push(chat);
    return chat;
  }

  /** What a session needs from the app around it. */
  #host(runtimeId: string) {
    return {
      changed: () => void this.refreshSessionsSoon(),
      gone: (c: Chat) => void this.reopenChat(c, true),
      exited: (c: Chat) => this.#followRestart(c),
      updates: () => void this.refreshUpdates(),
      notify: (c: Chat, kind: 'done' | 'ask') => this.#attention(c, kind),
      flash: (text: string) => this.flash(text),
      ask: (o: Parameters<App['ask']>[0]) => this.ask(o),
      auth: (why: 'wrong' | 'locked') => this.handleAuthError(why),
      authRequired: () => this.#authRequired,
      isActive: () => this.currentId === runtimeId && this.status === 'ready',
    };
  }

  handleAuthError(why: 'wrong' | 'locked') {
    this.#lastAuth = why;
    this.#stopEvents();
    if (this.status === 'ready') this.status = 'auth';
  }

  ask(opts: { title: string; body?: string; items?: string[]; confirm: string; danger?: boolean }): Promise<boolean> {
    this.dialog?.resolve(false);
    return new Promise((resolve) => {
      this.dialog = { ...opts, resolve: (ok) => { this.dialog = null; resolve(ok); } };
    });
  }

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

    for (const chat of open) {
      this.#cancelFollow(chat);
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

  /** Delete an open chat that has no row from disk: its file if pi has one, else close it directly. */
  async deleteChat(chat: Chat) {
    const file = chat.sessionFile;
    if (file) {
      const s: SessionSummary = { path: file, id: '', cwd: chat.runtime.cwd, name: chat.title || null, preview: null, modified: Date.now(), turns: 0 };
      return this.deleteSessions([s]);
    }
    const ok = await this.ask({ title: t('appmsg.delOne'), body: t('appmsg.delBody'), items: [chat.title || S.newSession], confirm: t('appmsg.del'), danger: true });
    if (ok) await this.closeChat(chat);
  }

  /** The server stopped these runtimes to delete their session: drop any open chats for them. */
  #dropClosed(ids: string[]) {
    const left = this.chats.filter((c) => ids.includes(c.runtime.id));
    if (!left.length) return;
    for (const chat of left) {
      this.#cancelFollow(chat);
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

  refreshSessionsSoon() {
    clearTimeout(this.#sessionsTimer);
    this.#sessionsTimer = setTimeout(() => void this.refreshSessions(), 800);
  }

  select(id: string | null) {
    this.currentId = id;
    this.inspectorDrawer = false;
    const c = this.chats.find((x) => x.runtime.id === id);
    if (c) {
      c.unseen = false;
      c.editors.pollSoon(150);
    }
    this.sidebarOpen = false;
    const url = new URL(location.href);
    if (id) url.searchParams.set('r', id);
    else url.searchParams.delete('r');
    overlays.setUrl(url);
  }

  /** `/reload`: pi has no in-process reload over RPC, so restart it on the same session. */
  async restartChat(chat: Chat) {
    try {
      const rt = await api.restartRuntime(chat.runtime.id, chat.sessionFile);
      this.#replace(chat, rt);
      this.select(rt.id);
    } catch (e) { this.#fail(e); }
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

  #cancelFollow(chat: Chat) {
    const id = this.#followTimers.get(chat);
    if (id !== undefined) {
      clearTimeout(id);
      this.#followTimers.delete(chat);
    }
  }

  #clearFollowTimers() {
    for (const id of this.#followTimers.values()) clearTimeout(id);
    this.#followTimers.clear();
  }

  /** Follow a successor runtime if another device restarted this session (e.g. `/reload` or update restart). */
  #followRestart(chat: Chat) {
    const file = chat.sessionFile;
    if (!file || this.#followTimers.has(chat)) return;
    const delays = [800, 1700, 3500]; // 0.8s, 2.5s, 6.0s cumulative
    let step = 0;
    const probe = async () => {
      this.#followTimers.delete(chat);
      if (!this.chats.includes(chat) || chat.link !== 'exited') return;
      const list = await api.runtimes().catch(() => []);
      if (!this.chats.includes(chat) || chat.link !== 'exited') return;
      if (list.some((r) => r.sessionPath === file && r.id !== chat.runtime.id)) {
        await this.reopenChat(chat, true);
        if (!this.chats.includes(chat) || chat.link !== 'exited') return;
      }
      if (step < delays.length) {
        this.#followTimers.set(chat, setTimeout(() => void probe(), delays[step++]));
      }
    };
    this.#followTimers.set(chat, setTimeout(() => void probe(), delays[step++]));
  }

  /** Start pi again on the same session file in the same list position. */
  async reopenChat(chat: Chat, quiet = false) {
    if (!this.chats.includes(chat) || this.#reopening.has(chat)) return;
    this.#reopening.add(chat);
    try {
      const rt = await api.openRuntime({ cwd: chat.runtime.cwd, sessionPath: chat.sessionFile });
      if (!this.chats.includes(chat)) return;
      const wasCurrent = this.currentId === chat.runtime.id;
      this.#replace(chat, rt);
      if (wasCurrent) this.select(rt.id);
      if (!quiet) this.flash(t('appmsg.reopened'));
    } catch (e) {
      if (quiet) return;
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
    if (this.chatFor(s.path)?.running) return this.flash(t('appmsg.moveBusy'));
    this.moveTarget = s;
    this.folderPicker = true;
  }

  /** Copy the session into `cwd`, open the copy, then ask whether the original should go. */
  async moveSession(s: SessionSummary, cwd: string) {
    if (this.#moving) return;
    this.#moving = true;
    try {
      let b: Branched;
      try {
        b = await api.moveSession(s.path, cwd);
      } catch (e) { return this.#fail(e); }
      let opened: Chat | null = null;
      try {
        const rt = await api.openRuntime({ cwd: b.cwd, sessionPath: b.path });
        opened = this.#attach(rt);
        this.select(opened.runtime.id);
        opened.prefill = { text: t('appmsg.movedNote', { from: s.cwd, to: b.cwd }), n: Date.now() };
      } catch (e) { this.#fail(e); }
      void this.refreshSessions();
      if (b.path === s.path) return this.flash(t('appmsg.moved'));
      const title = s.name || s.preview || S.untitled;
      const drop = await this.ask({ title: t('appmsg.moveDelTitle'), body: t('appmsg.moveDelBody', { folder: s.cwd }), items: [title], confirm: t('appmsg.del'), danger: true });
      if (!drop) return this.flash(t('appmsg.moved'));
      const open = this.chatFor(s.path);
      if (open && open !== opened) {
        this.#cancelFollow(open);
        this.#closed.add(open.runtime.id);
        open.dispose();
        this.chats = this.chats.filter((c) => c !== open);
      }
      try {
        this.#dropClosed((await api.deleteSession(s.path, true))?.closed ?? []);
        this.sessions = this.sessions.filter((x) => x.path !== s.path);
        this.flash(t('appmsg.movedDeleted'));
      } catch (e) { this.#fail(e); }
    } finally {
      this.#moving = false;
    }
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
    this.#cancelFollow(chat);
    chat.dispose();
    this.chats = this.chats.filter((c) => c !== chat);
    this.#closed.add(chat.runtime.id);
    await api.closeRuntime(chat.runtime.id).catch(() => {});
    if (this.currentId === chat.runtime.id) this.select(this.chats[0]?.runtime.id ?? null);
    void this.refreshSessions();
  }

  #fail(e: unknown) {
    if (e instanceof AuthError) { this.#lastAuth = e.why; this.#stopEvents(); this.status = 'auth'; }
    else this.error = (e as Error).message === 'network' ? t('appmsg.network') : (e as Error).message;
  }
}

export const app = new App();
setAuthHandler((why) => app.handleAuthError(why));
limits.setReadyCheck(() => app.status === 'ready');

// Coming back to the tab counts as having seen the current session.
window.addEventListener('focus', () => {
  const c = app.current;
  if (c) c.unseen = false;
});

// Back from the background (a phone puts a page to sleep and its connections with it), or the network is back:
// prioritize the visible session immediately, then stagger background sessions so mobile radios aren't saturated.
let hiddenAt = 0;
let wakeTimers: ReturnType<typeof setTimeout>[] = [];
const clearWakeTimers = () => {
  for (const id of wakeTimers) clearTimeout(id);
  wakeTimers = [];
};
const wake = (force = false) => {
  if (document.hidden && !force) {
    hiddenAt = Date.now();
    clearWakeTimers();
    return;
  }
  const awayMs = hiddenAt ? Date.now() - hiddenAt : 0;
  hiddenAt = 0;
  clearWakeTimers();
  const cur = app.current;
  if (cur) cur.conn.nudge(awayMs, force);
  app.wakeEvents(awayMs, force);
  let i = 0;
  for (const c of app.chats) {
    if (c === cur) continue;
    const delay = 150 * ++i;
    wakeTimers.push(setTimeout(() => { if (!document.hidden && app.chats.includes(c)) c.conn.nudge(awayMs, force); }, delay));
  }
};
document.addEventListener('visibilitychange', () => wake(false));
window.addEventListener('pageshow', () => wake(false));
window.addEventListener('online', () => wake(true));
