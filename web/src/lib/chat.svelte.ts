import { api } from './api';
import { limits } from './limits.svelte';
import { settings } from './settings.svelte';
import { providerName } from './limits';
import { BATON_NOTE, type BatonNote } from './baton';
import { REST_NOTE, type RestNote } from './rest';
import { BgTasks } from './bgtasks.svelte';
import {
  HISTORY_PART, appendRawMessage, batonSig, mergeRawHistory, rebuildItems, removeDeliveredFromQueue, trimQueueToPending,
  type HistoryPart, type LiveBaton,
} from './chat-history';
import { StreamComposer } from './chat-stream';
import { COMMAND as TODO_COMMAND, STATE_ENTRY as TODO_STATE, TOOL as TODO_TOOL, fromDetails as todoFromDetails, latestFromItems as todoFromItems, type Task as TodoTask } from '../addons/todo';
import { Connection } from './connection.svelte';
import { Subagents } from './subagents.svelte';
import { COMMAND as SA_COMMAND } from '../addons/subagents';
import { COMMAND as LENS_COMMAND } from '../addons/lens';
import { COMMAND as GOAL_COMMAND, STATE_ENTRY as GOAL_STATE, STATUS_KEY as GOAL_STATUS, fromState as goalFromState, isGoalGoing, type GoalState } from '../addons/goal';
import { Editors, type EditorHost } from './editor.svelte';
import { FlightAnchors } from './flight.svelte';
import { Live } from './live.svelte';
import { pinsFor } from './pins.svelte';
import { TimerBag } from './timers';
import type {
  BgTask, ExtensionRequest, ImagePart, ModelInfo, RuntimeInfo, SessionState, SessionStats,
  SlashCommand, ThinkingLevel, WireMessage,
} from './protocol';
import {
  applyResult, customLabel, itemsFromMessages, nextKey, subagentItem, taskItem, taskItemFromXml, userItem,
  type Block, type Item, type ToolBlock,
} from './transcript';
import { stripAnsi, textOf } from './util';
import { t } from './i18n';

export type { Block, Item, ToolBlock };

export interface Toast { id: number; text: string; level: 'info' | 'warning' | 'error' }

export interface ChatHost extends EditorHost {
  changed(): void;
  /** The server no longer has this pi (it restarted): open the same session again in a new one. */
  gone(chat: Chat): void;
  /** This pi ended; another device may have restarted it on the same session (then follow it there). */
  exited(chat: Chat): void;
  /** pi offered updates (the server answered the prompt): the list shows them. */
  updates(): void;
  /** A run finished or a question is waiting; the host decides whether anyone needs to be told. */
  notify(chat: Chat, kind: 'done' | 'ask'): void;
  /** The server refused this page's login (a ticket could not be had). */
  auth(why: 'wrong' | 'locked'): void;
  /** Whether the server requires authentication for WebSocket connections. */
  authRequired(): boolean;
}

export type Permission = 'auto' | 'manual';
const PERMISSION_KEY = 'pi-oven.permission';
const storedPermission = (): Permission => {
  try { return localStorage.getItem(PERMISSION_KEY) === 'manual' ? 'manual' : 'auto'; } catch { return 'auto'; }
};

type Dialog = Extract<ExtensionRequest, { method: 'select' | 'confirm' | 'input' | 'editor' }>;

export class Chat {
  runtime = $state<RuntimeInfo>() as RuntimeInfo;
  conn: Connection;
  /** The files open for editing here. */
  editors: Editors;
  /** Per-session DOM anchors for background-task and subagent orb flights. */
  flight = new FlightAnchors();
  /** What is happening to the folder's files (the file tab). */
  live: Live;
  /** What is pinned in this folder. */
  pins;
  /** The model's task list (the todo add-on), when the package is installed and has been used. */
  todo = $state<TodoTask[] | null>(null);
  /** Autonomous goal state (@narumitw/pi-goal), when that package is installed and a goal is active/ended. */
  goal = $state<GoalState | null>(null);
  /** Raw status line from pi-goal as a live fallback before sessionState arrives. */
  goalStatus = $state('');
  /** When the wait for the model's next answer began (a message sent, a tool finished), for the "waiting" bubble. */
  waitSince = $state(0);
  /** A message was sent and pi has not said it started yet. */
  #sending = $state(false);
  /** pi answered while the conversation was not in view (another tab was). */
  unreadReply = $state(false);
  /** Bumped when files may have changed under the explorer (pi ran a tool that writes). */
  filesRev = $state(0);

  items = $state<Item[]>([]);
  state = $state<SessionState | null>(null);
  stats = $state<SessionStats | null>(null);
  running = $state(false);
  /** When the run under way started (ms since epoch; kept by the server across reloads and reconnects). */
  runSince = $state<number | null>(null);
  #serverToolStarts: Record<string, number> = {};
  compacting = $state(false);
  retry = $state<string | null>(null);
  /** The 100h mode's place for this session: `at` is when the next try is due, empty while one is under way. */
  long = $state<{ attempt: number; max: number; at: number | null; error: string } | null>(null);
  /** Waiting for a usage limit to reset, to send `text` then (kept by the server). */
  resume = $state<{ at: number; text: string; tries: number; window: number | null; known: boolean } | null>(null);
  loaded = $state(false);
  queue = $state<{ steering: string[]; followUp: string[] }>({ steering: [], followUp: [] });
  commands = $state<SlashCommand[]>([]);
  models = $state<ModelInfo[]>([]);
  levels = $state<ThinkingLevel[]>([]);
  statuses = $state<Record<string, string>>({});
  widgets = $state<Record<string, string[]>>({});
  dialogs = $state<Dialog[]>([]);
  toasts = $state<Toast[]>([]);
  prefill = $state<{ text: string; images?: ImagePart[]; append?: boolean; n: number } | null>(null);
  /** Unsent composer draft, transcript scroll position, and git commit draft preserved across session switches. */
  draftText = '';
  draftImages: ImagePart[] = [];
  scrollTop: number | null = null;
  scrollStick = true;
  gitCommitMsg = '';
  permission = $state<Permission>('auto');
  /** Whether the conversation is on screen (not behind an open file): chips only fly to a bubble that can be seen. */
  chatVisible = $state(true);
  /** How far the effects have played each queue. Kept here, not in BgFlight, so switching sessions does not replay them. */
  played = { launch: 0, event: 0, handoff: 0, saLaunch: 0, saEvent: 0, saHand: 0 };
  /** Finished (or asking) while the person was looking elsewhere. */
  unseen = $state(false);
  /** Pending history requests for message-less sessions are cheap; flag lets the UI show a skeleton. */
  loadError = $state<string | null>(null);
  /** Older messages are there to load (scrolling up). */
  hasOlder = $state(false);
  loadingOlder = $state(false);
  /** How many of the person's messages come before the loaded ones (fork points are counted from the start). */
  userBase = $state(0);

  /** Subagent runs (pi-subagents): chips, tray and their notices. */
  sa: Subagents;

  #bg: BgTasks;
  #stream = new StreamComposer();
  #timers = new TimerBag();
  #statsTimer: ReturnType<typeof setTimeout> | undefined;
  #todoTimer: ReturnType<typeof setTimeout> | undefined;
  #goalTimer: ReturnType<typeof setTimeout> | undefined;
  #rereadTimer: ReturnType<typeof setTimeout> | undefined;
  #sendTimer: ReturnType<typeof setTimeout> | undefined;
  #toastSeq = 0;
  #metaLoaded = false;
  #metaLoading = false;
  #loading = false;
  #queued: any[] = [];
  #replaying = false;
  #disposed = false;
  #openSeq = 0;
  #loadSeq = 0;
  #modelSeq = 0;
  #settledWaiters: (() => void)[] = [];
  /** pi's messages as this page has them (latest window + ended messages since) for incremental reconnect loads. */
  #raw: WireMessage[] = [];
  #rawFrom = 0;
  /** The first thing the person said, when it is not loaded (for the title). */
  #firstUser = $state<string | null>(null);
  /** Baton Touch lines shown live before (or without) the session's persisted `oven-baton` note. */
  #batonLive: LiveBaton[] = [];

  constructor(runtime: RuntimeInfo, private host: ChatHost) {
    const { wsTicket: initialTicket, ...cleanRuntime } = runtime;
    this.runtime = cleanRuntime;
    this.#bg = new BgTasks({
      runtimeId: cleanRuntime.id,
      sessionFile: () => this.sessionFile,
      visible: () => this.chatVisible && !document.hidden && this.flight.mounted,
      running: () => this.running,
      items: () => this.items,
      addTaskItem: (item) => this.items.push(item),
      canNotifyIdle: () => !this.running && this.sa.running === 0 && !this.long && !this.resume && !isGoalGoing(this.goal),
      notifyDone: () => this.host.notify(this, 'done'),
    });
    this.sa = new Subagents({
      enabled: () => this.hasSubagents,
      sessionFile: () => this.sessionFile,
      visible: () => this.chatVisible && !document.hidden && this.flight.mounted,
      addNotice: (rec) => {
        const it = subagentItem({ ...rec, timestamp: typeof rec.timestamp === 'string' ? Date.parse(rec.timestamp) : rec.timestamp });
        if (!it || it.kind !== 'subagent') return null;
        const ids = it.notice.runIds;
        const dup = this.items.find((i) => i.kind === 'subagent' && (ids.length ? i.notice.runIds.some((r) => ids.includes(r)) : i.notice.text === it.notice.text));
        if (dup) return dup.key;
        this.items.push(it);
        return it.key;
      },
    });
    this.pins = pinsFor(cleanRuntime.cwd);
    this.editors = new Editors(cleanRuntime.id, cleanRuntime.cwd, host);
    this.live = new Live({
      cwd: cleanRuntime.cwd,
      items: () => this.items,
      running: () => this.running,
      asking: (tool) => this.dialogs.some((d) => d.method === 'confirm' && d.title === `Allow ${tool} to run?`),
      reread: (paths) => { if (!paths || this.editors.docs.some((d) => paths.includes(d.path))) this.editors.pollSoon(); },
      savedHere: (path) => this.editors.savedHere(path),
    });
    this.editors.onChatShown = () => (this.unreadReply = false);
    this.conn = new Connection(
      cleanRuntime.id,
      (rec) => this.#intake(rec),
      (again) => void this.#open(again),
      (why) => this.host.auth(why),
      { initialTicket, authRequired: () => this.host.authRequired() },
    );
  }

  // ── background-task surface (delegated to BgTasks for component compatibility) ──
  get bg() { return this.#bg.summary; }
  get bgOpen() { return this.#bg.open; }
  set bgOpen(v: boolean) { this.#bg.open = v; }
  get bgFocus() { return this.#bg.focus; }
  set bgFocus(v: string | null) { this.#bg.focus = v; }
  get bgChips(): BgTask[] { return this.#bg.chips; }
  get bgHandoffs() { return this.#bg.handoffs; }
  get bgHandoffHold() { return this.#bg.handoffHold; }
  get bgFading() { return this.#bg.fading; }
  get bgLanding() { return this.#bg.landing; }
  set bgLanding(v: string[]) { this.#bg.landing = v; }
  get bgLaunches() { return this.#bg.launches; }
  get bgEvents() { return this.#bg.events; }

  dismissBg(id: string) { this.#bg.dismiss(id); }
  landed(id: string) { this.#bg.landed(id); }
  refreshBgTasks() { return this.#bg.refresh(); }

  /** Release any hidden landing chips or held notice bubbles (when leaving the chat view or unmounting BgFlight). */
  flushFlightVisuals() {
    this.#bg.flushVisuals();
    this.sa.flushVisuals();
  }

  // ── add-on capabilities & state ──────────────────────────────────────────
  get hasTodo() { return this.commands.some((c) => c.name === TODO_COMMAND); }
  /** pi-subagents is installed (the add-on for it: chips, tray, notices). */
  get hasSubagents() { return this.commands.some((c) => c.name === SA_COMMAND); }
  get hasLens() { return this.commands.some((c) => c.name === LENS_COMMAND); }
  /** @narumitw/pi-goal is installed (the add-on for it: goal tray above the message box). */
  get hasGoal() { return this.commands.some((c) => c.name === GOAL_COMMAND); }
  get hasPermissionExt() { return this.commands.some((c) => c.name === 'oven-permission'); }

  /** The list as the package saved it (survives compaction, and covers calls made through another tool). */
  refreshTodo(delay = 0) {
    this.#timers.clear(this.#todoTimer);
    this.#todoTimer = this.#timers.timeout(async () => {
      const file = this.sessionFile;
      if (!file || !this.hasTodo) return;
      try {
        const { data } = await api.sessionState(file, TODO_STATE);
        const tasks = todoFromDetails(data);
        if (tasks) this.todo = tasks;
      } catch { /* the conversation's own copy stays */ }
    }, delay);
  }

  refreshGoal(delay = 0) {
    this.#timers.clear(this.#goalTimer);
    this.#goalTimer = this.#timers.timeout(async () => {
      const file = this.sessionFile;
      if (!file || !this.hasGoal) return;
      try {
        const { data } = await api.sessionState(file, GOAL_STATE);
        const parsed = goalFromState(data);
        if (parsed) {
          if (!parsed.text && this.goal?.id === parsed.id) parsed.text = this.goal.text;
          this.goal = parsed;
        } else {
          this.goal = null;
        }
      } catch { /* keep the current copy */ }
    }, delay);
  }

  /** Run a `/goal <subcommand>` action from the GoalTray bar (pause, resume, clear). */
  goalCmd(sub: 'pause' | 'resume' | 'clear') {
    if (!this.hasGoal) return;
    this.conn.request({ type: 'prompt', message: `/goal ${sub}` }).catch(() => {});
  }

  setPermission(mode: Permission) {
    this.permission = mode;
    try { localStorage.setItem(PERMISSION_KEY, mode); } catch { /* private mode */ }
    // Extension commands run immediately, even mid-run, and never reach the model.
    this.conn.request({ type: 'prompt', message: `/oven-permission ${mode}` }).catch(() => {});
  }

  get link() { return this.conn.link; }
  get sessionFile() { return this.state?.sessionFile ?? this.runtime.sessionPath ?? undefined; }
  get contextPercent(): number | null { return this.stats?.contextUsage?.percent ?? null; }

  get title(): string {
    if (this.state?.sessionName) return this.state.sessionName;
    if (this.#firstUser != null) return this.#firstUser.slice(0, 80);
    const first = this.items.find((i) => i.kind === 'user');
    return first && first.kind === 'user' && first.text ? first.text.split('\n')[0].slice(0, 80) : '';
  }

  // ── loading & history ────────────────────────────────────────────────────
  /** Records that arrive while history is loading are held, then applied in order. */
  async #open(again = false) {
    const seq = ++this.#openSeq;
    this.#loading = true;
    this.#queued = [];
    // Connected again (a phone that slept, a dropped link): only the history that came meanwhile.
    await this.load(again);
    if (seq !== this.#openSeq || this.#disposed) return;
    const queued = this.#queued;
    this.#loading = false;
    this.#queued = [];
    this.#replaying = true;
    for (const rec of queued) this.#onRecord(rec);
    this.#replaying = false;
    this.#bg.settleNotices(this.items);
  }

  #intake(rec: any) {
    const expanded: any[] = rec.type === 'oven_replay' ? rec.events : [rec];
    for (const r of expanded) {
      if (this.#loading) this.#queued.push(r);
      else this.#onRecord(r);
    }
  }

  #historyAsk(extra: Record<string, unknown> = {}) {
    return { type: 'get_messages', oven_tail: { bytes: HISTORY_PART }, ...extra };
  }

  #rebuild() {
    const { items, batonLive } = rebuildItems(this.#raw, this.items, this.#batonLive);
    this.#batonLive = batonLive;
    this.items = items;
  }

  /** The part before what is loaded (the reader scrolled up to the top). */
  async loadOlder() {
    const first = this.#raw[0];
    if (!this.hasOlder || this.loadingOlder || first?.timestamp == null) return;
    this.loadingOlder = true;
    const seq = this.#loadSeq;
    try {
      const r = await this.conn.request<HistoryPart>(this.#historyAsk({ oven_before: { n: this.#rawFrom, ts: first.timestamp } }));
      if (seq !== this.#loadSeq) return; // the history was loaded again meanwhile
      if (r.reset) return void this.load();
      this.#raw = [...r.messages, ...this.#raw];
      this.#rawFrom = r.from ?? 0;
      this.#took(r);
      // Put in front, not drawn again: what is on screen now (live reply, notices, running tools) is not in history.
      this.items = [...itemsFromMessages(r.messages), ...this.items];
      this.sa.restore(this.items);
    } catch { /* stays as it is; scrolling up again asks again */ } finally {
      this.loadingOlder = false;
    }
  }

  #took(r: HistoryPart) {
    this.hasOlder = this.#rawFrom > 0;
    this.userBase = r.usersBefore ?? 0;
    if (r.firstUser !== undefined || this.#rawFrom === 0) this.#firstUser = this.#rawFrom > 0 ? (r.firstUser ?? null) : null;
  }

  async load(since = false) {
    const seq = ++this.#loadSeq;
    // Pipeline commands/models/thinking levels alongside state & history on first open so pi handles them in one burst.
    if (!this.#metaLoaded) void this.#loadMeta();
    try {
      const last = this.#raw[this.#raw.length - 1];
      const ask = this.#historyAsk(since && last?.timestamp != null ? { oven_since: { n: this.#rawFrom + this.#raw.length, ts: last.timestamp } } : {});
      const [state, msgs] = await Promise.all([
        this.conn.request<SessionState>({ type: 'get_state' }),
        this.conn.request<HistoryPart>(ask),
      ]);
      if (seq !== this.#loadSeq) return; // a later load is under way: an older answer must not overwrite it
      this.conn.markLoaded();
      this.#stream.clearSkip();
      this.#takeState(state);
      this.running = state.isStreaming;
      if (!this.running) this.runSince = null;
      this.compacting = state.isCompacting;
      const merged = mergeRawHistory(this.#raw, this.#rawFrom, msgs);
      this.#raw = merged.raw;
      this.#rawFrom = merged.from;
      if (merged.tookMeta) this.#took(msgs);
      this.#rebuild();
      this.todo = todoFromItems(this.items);
      this.sa.restore(this.items);
      this.#bg.settleNotices(this.items);
      this.loaded = true;
      this.loadError = null;
      this.host.changed();
      void this.refreshStats();
      void this.#bg.refresh();
      if (this.hasTodo && this.sessionFile && !this.todo) this.refreshTodo();
      if (this.hasGoal) this.refreshGoal();
    } catch (e) {
      if (seq === this.#loadSeq) this.loadError = (e as Error).message;
    }
  }

  async #loadMeta() {
    if (this.#metaLoading) return;
    this.#metaLoading = true;
    try {
      const [cmds, models, levels] = await Promise.allSettled([
        this.conn.request<{ commands: SlashCommand[] }>({ type: 'get_commands' }),
        this.conn.request<{ models: ModelInfo[] }>({ type: 'get_available_models' }),
        this.conn.request<{ levels: ThinkingLevel[] }>({ type: 'get_available_thinking_levels' }),
      ]);
      if (this.#disposed) return;
      if (cmds.status === 'fulfilled') {
        this.commands = cmds.value.commands;
        this.refreshTodo();
        this.refreshGoal();
        // Restore active background subagents now that commands (hasSubagents) are populated.
        if (this.items.length) this.sa.restore(this.items);
      }
      if (models.status === 'fulfilled') this.models = models.value.models;
      if (levels.status === 'fulfilled') this.levels = levels.value.levels;
      if (cmds.status === 'fulfilled' && models.status === 'fulfilled' && levels.status === 'fulfilled') {
        this.#metaLoaded = true;
      }
    } finally {
      this.#metaLoading = false;
    }
  }

  #rereadSoon() {
    this.#timers.clear(this.#rereadTimer);
    this.#rereadTimer = this.#timers.timeout(() => {
      void this.refreshStats();
      void this.conn.request<SessionState>({ type: 'get_state' }).then((st) => this.#takeState(st)).catch(() => {});
    }, 400);
  }

  /** Reconcile pi's state and drop queued entries that pi has already delivered. */
  #takeState(s: SessionState) {
    this.state = s;
    const next = trimQueueToPending(this.queue, s.pendingMessageCount);
    if (next !== this.queue) this.queue = next;
  }

  /** `err` is already on screen: the newest reply's error block says it. */
  #shownError(err?: string): boolean {
    if (!err) return false;
    for (let i = this.items.length - 1; i >= Math.max(0, this.items.length - 6); i--) {
      const it = this.items[i];
      if (it.kind === 'assistant') return it.error === err;
    }
    return false;
  }

  #batonArrived(n: BatonNote, fromNote: boolean, ts?: number) {
    const sig = batonSig(n);
    const live = this.#batonLive.find((b) => b.sig === sig);
    if (fromNote) {
      if (live) {
        this.#batonLive = this.#batonLive.filter((b) => b !== live);
        // Already drawn when the server said so (by key: the list holds reactive copies, not the objects pushed).
        if (this.items.some((i) => i.key === live.key)) return;
      }
      this.items.push({ kind: 'baton', key: nextKey(), note: n, ts });
      return;
    }
    if (live) return;
    const key = nextKey(), now = Date.now();
    this.items.push({ kind: 'baton', key, note: n, ts: now });
    this.#batonLive = [...this.#batonLive.filter((b) => now - b.ts < 3_600_000), { sig, note: n, key, ts: now }];
  }

  /** A message of the person's arrived in the conversation: it is no longer waiting. */
  #delivered(m: WireMessage | undefined) {
    if (m?.role !== 'user') return;
    const next = removeDeliveredFromQueue(this.queue, textOf(m.content));
    if (next !== this.queue) this.queue = next;
  }

  async refreshStats() {
    try { this.stats = await this.conn.request<SessionStats>({ type: 'get_session_stats' }); } catch { /* process may be gone */ }
  }

  #scheduleStats() {
    this.#timers.clear(this.#statsTimer);
    this.#statsTimer = this.#timers.timeout(() => void this.refreshStats(), 400);
  }

  // ── commands ─────────────────────────────────────────────────────────────
  async send(text: string, images: ImagePart[] = [], mode: 'steer' | 'followUp' = 'steer'): Promise<boolean> {
    const cmd: Record<string, unknown> = { type: 'prompt', message: text };
    if (images.length) cmd.images = images;
    if (this.running) cmd.streamingBehavior = mode;
    // Show that the model is being waited for right away, not only once pi reports that it started (a /command starts nothing).
    if (!this.running && !text.trim().startsWith('/')) {
      this.waitSince = Date.now();
      this.#sending = true;
      this.#timers.clear(this.#sendTimer);
      // While server auto-compaction is running, the prompt waits until compaction ends; keep the wait indicator alive.
      const expire = () => {
        if (this.compacting) { this.#sendTimer = this.#timers.timeout(expire, 5_000); return; }
        this.#sending = false;
      };
      this.#sendTimer = this.#timers.timeout(expire, 15_000);
    }
    try {
      const r = await this.conn.request<{ held?: unknown } | undefined>(cmd);
      // The plan is used up: Zero-Waste keeps the message and sends it at the reset (the strip above shows it).
      if (r?.held) { this.#sending = false; this.waitSince = 0; }
      return true;
    } catch (e) {
      this.#sending = false;
      this.notice('error', (e as Error).message);
      return false;
    }
  }

  /** True while the model has been asked and nothing of its answer is on screen yet (and no tool is running meanwhile). */
  get waiting(): boolean {
    if (!this.running && !this.#sending) return false;
    const last = this.items[this.items.length - 1];
    if (!last) return this.#sending;
    if (last.kind === 'assistant') {
      if (last.live) return last.blocks.length === 0;
      return !last.blocks.some((b) => !!b && b.type === 'tool' && (b.status === 'running' || b.status === 'pending'));
    }
    return true;
  }

  abort() { this.conn.request({ type: 'abort' }).catch(() => {}); }

  #waitSettled(maxMs = 1500): Promise<void> {
    if (!this.running || this.#disposed) return Promise.resolve();
    return new Promise((resolve) => {
      const done = () => {
        this.#timers.clear(t);
        const i = this.#settledWaiters.indexOf(done);
        if (i >= 0) this.#settledWaiters.splice(i, 1);
        resolve();
      };
      const t = this.#timers.timeout(done, maxMs);
      this.#settledWaiters.push(done);
    });
  }

  /** Send now: stop the run, and send what was waiting in the queue together with this, as one new message.
      Wait briefly for `agent_settled` if the RPC response arrives before the event so the prompt starts a fresh run. */
  async sendNow(text: string, images: ImagePart[] = []) {
    let waiting: string[] = [];
    try {
      const q = await this.conn.request<{ steering?: string[]; followUp?: string[] }>({ type: 'clear_queue' });
      waiting = [...(q?.steering ?? []), ...(q?.followUp ?? [])];
    } catch { /* nothing was queued, or an older pi: send what was typed */ }
    const message = [...waiting, text].filter((t) => t.trim()).join('\n\n');
    if (!message && !images.length) return;
    try {
      await this.conn.request({ type: 'abort' });
    } catch (e) {
      this.notice('error', (e as Error).message);
      return;
    }
    if (this.running) await this.#waitSettled();
    await this.send(message, images);
  }

  async setModel(m: ModelInfo) {
    const seq = ++this.#modelSeq;
    try {
      await this.conn.request({ type: 'set_model', provider: m.provider, modelId: m.id });
      if (seq !== this.#modelSeq || this.#disposed) return;
      this.#takeState(await this.conn.request<SessionState>({ type: 'get_state' }));
      void this.refreshStats();
      void this.#recommendedLevel(m, seq);
    } catch (e) { this.notice('error', (e as Error).message); }
  }

  /** Start from the level set for this model in Settings, else its provider's recommendation, else pi's default. */
  async #recommendedLevel(m: ModelInfo, seq: number) {
    try {
      const [prefs, rec, lv] = await Promise.all([
        api.modelPrefs().catch(() => null),
        api.recommendedLevels().catch(() => ({}) as Record<string, Record<string, string>>),
        this.conn.request<{ levels: ThinkingLevel[] }>({ type: 'get_available_thinking_levels' }),
      ]);
      if (seq !== this.#modelSeq || this.#disposed) return;
      if (this.state?.model && (this.state.model.provider !== m.provider || this.state.model.id !== m.id)) return;
      this.levels = lv.levels;
      const set = prefs?.thinking[`${m.provider}/${m.id}`];
      if (set === 'pi') return;
      const want = (set ?? rec[m.provider]?.[m.id]) as ThinkingLevel | undefined;
      if (want && lv.levels.includes(want) && this.state?.thinkingLevel !== want) await this.setThinking(want);
    } catch { /* no recommendation: keep the level */ }
  }

  /** The model list as pi has it now (models.json changed on another page; the server had pi read it again). */
  async refreshModels() {
    try { this.models = (await this.conn.request<{ models: ModelInfo[] }>({ type: 'get_available_models' })).models; } catch { /* stays */ }
  }

  /** Reload models.json in pi via `/oven-models` and fetch the updated list. */
  async reloadModels(): Promise<ModelInfo[]> {
    try {
      if (this.commands.some((c) => c.name === 'oven-models')) {
        await this.conn.request({ type: 'prompt', message: '/oven-models' });
        this.#takeState(await this.conn.request<SessionState>({ type: 'get_state' }));
        void this.refreshStats();
      }
      const r = await this.conn.request<{ models: ModelInfo[] }>({ type: 'get_available_models' });
      this.models = r.models;
    } catch { /* the list stays as it was */ }
    return this.models;
  }

  async setThinking(level: ThinkingLevel) {
    try {
      await this.conn.request({ type: 'set_thinking_level', level });
      if (this.state) this.state.thinkingLevel = level;
    } catch (e) { this.notice('error', (e as Error).message); }
  }

  async rename(name: string) {
    try {
      await this.conn.request({ type: 'set_session_name', name });
      if (this.state) this.state.sessionName = name;
      this.host.changed();
    } catch (e) { this.notice('error', (e as Error).message); }
  }

  async compact(instructions?: string) {
    try {
      await this.conn.request({ type: 'compact', ...(instructions ? { customInstructions: instructions } : {}) });
    } catch (e) { this.notice('error', (e as Error).message); }
  }

  async newSession() {
    try {
      await this.conn.request({ type: 'new_session' });
      await this.load();
    } catch (e) { this.notice('error', (e as Error).message); }
  }

  /** Branch into a new session from the n-th user message (0-based). */
  async fork(userIndex: number, mode: 'rewrite' | 'regenerate' | 'rewind' = 'rewrite') {
    try {
      const { messages } = await this.conn.request<{ messages: { entryId: string; text: string }[] }>({ type: 'get_fork_messages' });
      const target = messages[userIndex];
      if (!target) throw new Error(t('chatmsg.noFork'));
      const res = await this.conn.request<{ text: string; cancelled: boolean }>({ type: 'fork', entryId: target.entryId });
      if (res.cancelled) return;
      await this.load();
      if (mode === 'rewrite') this.prefill = { text: res.text, n: Date.now() };
      else if (mode === 'regenerate') await this.send(res.text);
    } catch (e) { this.notice('error', (e as Error).message); }
  }

  respond(id: string, answer: { value: string } | { confirmed: boolean } | { cancelled: true }) {
    this.conn.send({ type: 'extension_ui_response', id, ...answer });
    this.dialogs = this.dialogs.filter((d) => d.id !== id);
  }

  notice(level: 'info' | 'warn' | 'error', text: string) {
    this.items.push({ kind: 'notice', key: nextKey(), level, text, ts: Date.now() });
  }

  dismissToast(id: number) {
    this.toasts = this.toasts.filter((t) => t.id !== id);
  }

  toast(text: string, level: Toast['level'] = 'info') {
    const id = ++this.#toastSeq;
    this.toasts.push({ id, text, level });
    this.#timers.timeout(() => {
      if (this.toasts.some((t) => t.id === id)) this.toasts = this.toasts.filter((t) => t.id !== id);
    }, 5000);
  }

  async resumeAct(action: 'now' | 'stop') {
    try { await api.resumeAct(this.runtime.id, action); } catch (e) { this.notice('error', (e as Error).message); }
  }

  async longAct(action: 'now' | 'stop') {
    try { await api.longAct(this.runtime.id, action); } catch (e) { this.notice('error', (e as Error).message); }
  }

  dispose() {
    this.#disposed = true;
    const waiters = this.#settledWaiters.splice(0);
    for (const w of waiters) w();
    this.#timers.dispose();
    this.#bg.dispose();
    this.#stream.dispose();
    this.flight.clear();
    this.sa.dispose();
    this.live.dispose();
    this.editors.dispose();
    this.conn.dispose();
  }

  // ── event stream ─────────────────────────────────────────────────────────
  #liveAssistant(create = true, ts?: number) {
    const last = this.items[this.items.length - 1];
    if (last?.kind === 'assistant' && last.live) return last;
    if (!create) return undefined;
    this.items.push({ kind: 'assistant', key: nextKey(), blocks: [], live: true, ts: ts ?? Date.now() });
    return this.items[this.items.length - 1] as Extract<Item, { kind: 'assistant' }>;
  }

  #findTool(id: string): ToolBlock | undefined {
    for (let i = this.items.length - 1, seen = 0; i >= 0 && seen < 40; i--, seen++) {
      const it = this.items[i];
      if (it.kind !== 'assistant') continue;
      const hit = it.blocks.find((b): b is ToolBlock => !!b && b.type === 'tool' && b.id === id);
      if (hit) return hit;
    }
  }

  #setLong(s: { attempt: number; max: number; inMs: number | null; error: string } | null | undefined) {
    this.long = s ? { attempt: s.attempt, max: s.max, at: s.inMs == null ? null : Date.now() + s.inMs, error: s.error } : null;
  }

  #setResume(s: { inMs: number; text: string; tries: number; window?: number | null; known?: boolean } | null | undefined) {
    this.resume = s ? { at: Date.now() + s.inMs, text: s.text, tries: s.tries, window: s.window ?? null, known: s.known ?? true } : null;
  }

  #onRecord(rec: any) {
    switch (rec.type) {
      case 'oven_files':
        this.live.watched(rec.files ?? [], !!rec.more);
        break;
      case 'oven_attached':
        this.live.resync();
        this.#setLong(rec.long);
        this.#setResume(rec.resume);
        if (typeof rec.runStartedAt === 'number') this.runSince = rec.runStartedAt;
        this.#serverToolStarts = rec.toolStartedAt && typeof rec.toolStartedAt === 'object' ? rec.toolStartedAt : {};
        break;
      case 'oven_resume':
        this.#setResume(rec.state);
        void limits.refresh();
        if (rec.gaveUp) this.notice('error', t('resume.gaveUp'));
        break;
      case 'oven_baton':
        this.#batonArrived(rec as BatonNote, false);
        if (rec.model) void this.conn.request<SessionState>({ type: 'get_state' }).then((st) => this.#takeState(st)).catch(() => {});
        if (!rec.at) limits.swapped(rec.provider, rec.email ?? rec.model);
        break;
      case 'oven_account':
        this.notice('info', t('accounts.elsewhere', { provider: providerName(rec.provider), who: rec.email || rec.provider }));
        limits.swapped(rec.provider, rec.email ?? rec.provider);
        break;
      case 'oven_long':
        this.#setLong(rec.state);
        if (rec.gaveUp) this.notice('error', t('long.gaveUp'));
        break;
      case 'oven_unheld':
        this.prefill = { text: rec.text ?? '', images: Array.isArray(rec.images) ? rec.images : undefined, append: true, n: Date.now() };
        break;
      case 'oven_halt':
        this.notice('error', t('chatmsg.halted', { n: rec.fails }));
        break;
      case 'oven_exit':
        this.running = false;
        this.runSince = null;
        this.long = null;
        this.resume = null;
        this.notice('error', t('chatmsg.exited', { code: rec.code != null ? t('chatmsg.code', { n: rec.code }) : '' }));
        this.host.changed();
        this.host.exited(this);
        break;
      case 'oven_update':
        this.host.updates();
        break;
      case 'oven_gone':
        this.running = false;
        this.runSince = null;
        this.long = null;
        this.resume = null;
        this.#stream.clearSkip();
        this.host.gone(this);
        break;
      case 'oven_lagged':
        break;

      case 'agent_start':
        this.#bg.onAgentStart();
        this.#stream.markRef();
        if (!this.#sending) this.waitSince = this.#replaying ? (this.runSince ?? Date.now()) : Date.now();
        this.#sending = false;
        this.running = true;
        // During replay, preserve the server's real runStartedAt so reconnects/reloads don't reset the clock to 0:00.
        if (!this.#replaying || this.runSince == null) this.runSince = Date.now();
        this.host.changed();
        break;
      case 'agent_settled': {
        const wasRunning = this.running;
        this.running = false;
        this.runSince = null;
        this.#serverToolStarts = {};
        this.#stream.clearSkip();
        for (const w of this.#settledWaiters.splice(0)) w();
        this.queue = { steering: [], followUp: [] };
        this.#sending = false;
        this.#bg.onAgentSettled();
        this.retry = null;
        for (const it of this.items) if (it.kind === 'assistant') it.live = false;
        this.host.changed();
        void this.refreshStats();
        void this.conn.request<SessionState>({ type: 'get_state' }).then((s) => this.#takeState(s)).catch(() => {});
        if (wasRunning && !this.#replaying && !this.long && !this.resume && this.bg.running === 0 && this.sa.running === 0 && !isGoalGoing(this.goal)) {
          this.host.notify(this, 'done');
        }
        if (this.hasGoal) this.refreshGoal(200);
        break;
      }
      case 'turn_end':
        this.#scheduleStats();
        break;

      case 'message_start':
        this.#stream.clearSkip();
        this.#delivered(rec.message as WireMessage);
        if (rec.message?.role === 'assistant') {
          const ts = rec.message.timestamp as number | undefined;
          if (this.#stream.startAssistant(ts, this.items, this.#replaying, this.#loading)) {
            this.#liveAssistant(true, ts);
          }
        }
        break;
      case 'message_update':
        if (!this.#stream.skipping && rec.assistantMessageEvent) {
          const live = this.#liveAssistant();
          if (live) this.#stream.onAssistantEvent(live, rec.assistantMessageEvent, rec.usage?.output);
        }
        break;
      case 'message_end':
        appendRawMessage(this.#raw, rec.message as WireMessage);
        this.#onMessageEnd(rec.message as WireMessage);
        break;

      case 'tool_execution_start': {
        const tool = this.#findTool(rec.toolCallId);
        if (tool) {
          tool.status = 'running';
          tool.args = rec.args ?? tool.args;
          const serverStart = this.#serverToolStarts[rec.toolCallId];
          if (typeof serverStart === 'number') tool.startedAt = serverStart;
          else if (!this.#replaying) tool.startedAt = Date.now();
        }
        if (!this.#replaying) this.sa.started(rec.toolCallId, rec.toolName, rec.args);
        this.#bg.onToolStart(rec.toolCallId, rec.toolName, this.#replaying);
        break;
      }
      case 'tool_execution_update': {
        const tool = this.#findTool(rec.toolCallId);
        if (tool) tool.output = textOf(rec.partialResult?.content);
        this.sa.updated(rec.toolCallId, rec.toolName, rec.partialResult?.details);
        break;
      }
      case 'tool_execution_end': {
        this.#stream.markRef();
        this.waitSince = Date.now();
        if (/^(edit|write|bash|codemode)/.test(rec.toolName) && !this.#replaying) { this.filesRev++; this.editors.pollSoon(); }
        if (rec.toolName === TODO_TOOL && !rec.isError) {
          const tasks = todoFromDetails(rec.result?.details);
          if (tasks) this.todo = tasks;
          else if (!this.#replaying) this.refreshTodo(400);
        } else if (rec.toolName === 'codemode' && !this.#replaying && this.hasTodo) this.refreshTodo(400);
        const tool = this.#findTool(rec.toolCallId);
        if (tool) {
          applyResult(tool, { content: rec.result?.content, details: rec.result?.details, isError: rec.isError });
          tool.durationMs = rec.durationMs;
          if (!this.#replaying) this.live.ended(tool, /declined this tool call/.test(tool.output));
        }
        this.sa.ended(rec.toolCallId, rec.toolName, rec.result?.details, !!rec.isError);
        this.#bg.onToolEnd(rec.toolCallId, rec.toolName, rec.result?.details, !!rec.isError, this.#replaying);
        break;
      }

      case 'bash_execution_update': {
        const last = this.items[this.items.length - 1];
        if (last?.kind === 'bash' && last.running) last.output += rec.delta;
        break;
      }
      case 'queue_update':
        this.queue = { steering: rec.steering ?? [], followUp: rec.followUp ?? [] };
        break;
      case 'session_info_changed':
        if (this.state) this.state.sessionName = rec.name;
        this.host.changed();
        break;
      case 'thinking_level_changed':
        if (this.state) this.state.thinkingLevel = rec.level;
        break;

      case 'compaction_start':
        this.compacting = true;
        break;
      case 'compaction_end':
        this.compacting = false;
        if (rec.errorMessage) this.notice('error', t('chatmsg.compactFailed', { err: rec.errorMessage }));
        else if (!rec.aborted && rec.result) void this.load();
        break;
      case 'auto_retry_start':
        this.retry = `${rec.attempt}/${rec.maxAttempts}`;
        if (!this.long && !this.#shownError(rec.errorMessage)) this.notice('warn', t('chatmsg.retrying', { n: rec.attempt, max: rec.maxAttempts, err: rec.errorMessage }));
        break;
      case 'auto_retry_end':
        this.retry = null;
        if (!rec.success && !this.long && !/retry cancelled/i.test(rec.finalError ?? '')) this.notice('error', this.#shownError(rec.finalError) ? t('chatmsg.retryFailedShort') : t('chatmsg.retryFailed', { err: rec.finalError ?? '' }));
        break;

      case 'extension_ui_request':
        this.#onExtensionUi(rec as ExtensionRequest);
        break;
    }
  }

  #onMessageEnd(m: WireMessage) {
    switch (m.role) {
      case 'assistant': {
        if (this.#stream.consumeSkip(m.timestamp)) return;
        const live = this.#liveAssistant();
        if (!live) return;
        this.#stream.finishAssistant(live, m, this.items);
        if (!this.#replaying && this.editors.active !== null) this.unreadReply = true;
        break;
      }
      case 'user': {
        this.#stream.markRef();
        const x = taskItemFromXml(textOf(m.content));
        if (x) {
          this.items.push({ kind: 'task', key: nextKey(), id: x.id, name: x.name, command: '', status: x.status, exitCode: undefined, durationMs: undefined, text: x.name, ts: m.timestamp });
          if (!this.#replaying) this.#bg.taskArrived(x.id, x.status);
          break;
        }
        if (m.timestamp == null || !this.items.some((i) => i.kind === 'user' && i.ts === m.timestamp)) this.items.push(userItem(m));
        break;
      }
      case 'toolResult': {
        const tool = m.toolCallId ? this.#findTool(m.toolCallId) : undefined;
        if (tool) applyResult(tool, m);
        break;
      }
      case 'bashExecution':
        if (m.timestamp != null && this.items.some((i) => i.kind === 'bash' && i.ts === m.timestamp)) break;
        this.items.push({
          kind: 'bash', key: nextKey(), command: m.command ?? '', output: m.output ?? '', exitCode: m.exitCode,
          cancelled: !!m.cancelled, truncated: !!m.truncated, running: false, ts: m.timestamp,
        });
        break;
      case 'custom': {
        const item = taskItem(m) ?? subagentItem(m);
        if (item?.kind === 'subagent' && this.items.some((i) => i.kind === 'subagent' && i.notice.runIds.some((r) => item.notice.runIds.includes(r)))) break;
        if (item) {
          this.items.push(item);
          if (!this.#replaying && item.kind === 'task') this.#bg.taskArrived(item.id, item.status);
          if (!this.#replaying && item.kind === 'subagent') this.sa.arrived(item.notice, item.key);
        } else if (m.customType === BATON_NOTE) this.#batonArrived((m.details ?? {}) as BatonNote, true, m.timestamp);
        else if (m.customType === REST_NOTE) this.items.push({ kind: 'rest', key: nextKey(), note: (m.details ?? {}) as RestNote, ts: m.timestamp });
        else if (m.display) this.items.push({ kind: 'summary', key: nextKey(), label: customLabel(m.customType), text: textOf(m.content), ts: m.timestamp });
        break;
      }
    }
  }

  #onExtensionUi(r: ExtensionRequest) {
    switch (r.method) {
      case 'select': case 'confirm': case 'input': case 'editor':
        if (this.dialogs.some((d) => d.id === r.id)) break;
        this.dialogs.push(r);
        this.host.notify(this, 'ask');
        if ('timeout' in r && r.timeout) {
          this.#timers.timeout(() => {
            if (this.dialogs.some((d) => d.id === r.id)) this.dialogs = this.dialogs.filter((d) => d.id !== r.id);
          }, r.timeout + 500);
        }
        break;
      case 'notify':
        if (settings.extNotices || r.notifyType === 'error') this.toast(stripAnsi(r.message), r.notifyType ?? 'info');
        break;
      case 'setStatus': {
        if (r.statusKey === 'background-tasks') {
          this.#bg.onStatus(r.statusText, this.#replaying);
          break;
        }
        if (r.statusKey === GOAL_STATUS) {
          this.goalStatus = r.statusText ? stripAnsi(r.statusText).trim() : '';
          if (!this.goalStatus) this.goal = null;
          this.refreshGoal(150);
          break;
        }
        if (r.statusKey === 'oven-limits') {
          void limits.refresh();
          break;
        }
        if (r.statusKey === 'oven-permission') {
          // The server's choice is the truth (shared by every device). Only when nothing was ever chosen there
          // is the choice this browser kept from before brought over.
          this.permission = r.statusText?.startsWith('manual') ? 'manual' : 'auto';
          if (r.statusText?.endsWith('-default') && storedPermission() !== this.permission) this.setPermission(storedPermission());
          break;
        }
        const text = r.statusText ? stripAnsi(r.statusText).trim() : '';
        if (text && text !== '−') this.statuses[r.statusKey] = text;
        else delete this.statuses[r.statusKey];
        if (!this.#replaying) this.#rereadSoon();
        break;
      }
      case 'setWidget': {
        const lines = (r.widgetLines ?? []).map(stripAnsi).filter((l) => l.trim());
        if (lines.length) this.widgets[r.widgetKey] = lines;
        else delete this.widgets[r.widgetKey];
        break;
      }
      case 'set_editor_text':
        this.prefill = { text: r.text, n: Date.now() };
        break;
    }
  }
}
