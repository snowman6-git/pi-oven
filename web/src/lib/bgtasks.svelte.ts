// Background tasks of one session (`pi-background-tasks`): polling, batch ordering, launch/celebrate/handoff
// flight queues, and session-tail notice recovery. Mirrors `Subagents` so `Chat` stays focused on session flow.

import { api } from './api';
import { orderBatch } from './bgorder';
import { parseBgStatus, type BgSummary } from './chat-history';
import type { BgTask } from './protocol';
import { TimerBag } from './timers';
import { taskItem, type Item } from './transcript';

export interface BgTasksHost {
  runtimeId: string;
  sessionFile(): string | undefined;
  /** True when the conversation is visible and `BgFlight` is mounted to play flights. */
  visible(): boolean;
  running(): boolean;
  items(): Item[];
  addTaskItem(item: Item): void;
  /** True when finishing the last background task should fire a desktop/audio "done" alert. */
  canNotifyIdle(): boolean;
  notifyDone(): void;
}

export class BgTasks {
  /** From pi-background-tasks' status line ("bg 2 running · 1 failed · 1 done"). */
  summary = $state<BgSummary>({ running: 0, failed: 0, stopped: 0, done: 0 });
  open = $state(false);
  /** The task to show opened when the list is: set by clicking its chip. */
  focus = $state<string | null>(null);
  /** Every task of this session as the server last reported it. Each gets a chip of its own. */
  tasks = $state<BgTask[]>([]);
  /** Finished while someone was watching: the chip stays a little, so the result is not missed. */
  fresh = $state<string[]>([]);
  /** Task ids in the order they first showed up here (stable left-to-right chip order). */
  order = $state<string[]>([]);
  /** A chip whose task has ended hands itself over to the conversation: the effect flies it to its notice bubble. */
  handoffs = $state<{ n: number; id: string }[]>([]);
  handoffHold = $state<string[]>([]);
  /** Chips that are on their way out (the notice never came): fading. */
  fading = $state<string[]>([]);
  /** Just started: its chip stays hidden until the ember lands on it. */
  landing = $state<string[]>([]);
  /** Launches for the effect to play, oldest first. */
  launches = $state<{ n: number; toolId: string; taskId: string | null }[]>([]);
  /** Tasks that just ended, oldest first; the chip pops once for each. */
  events = $state<{ n: number; id: string; status: BgTask['status'] }[]>([]);

  #timers = new TimerBag();
  #launchSeq = 0;
  #bgEventSeq = 0;
  #handoffSeq = 0;
  #bgTimer: ReturnType<typeof setTimeout> | undefined;
  #bgBaseline = false;
  #bgFetching = false;
  #noticeTimer: ReturnType<typeof setTimeout> | undefined;
  #noticeBusy = false;
  #bgDoneTimer: ReturnType<typeof setTimeout> | undefined;
  #placeTimer: ReturnType<typeof setTimeout> | undefined;
  #pendingSince = 0;

  /** Tool calls that can start background tasks and have not returned yet (toolCallId -> tool name). */
  #launching = new Map<string, string>();
  /** Tasks that have just turned up and are not placed in the row yet (id -> the tool row they leave from). */
  #pending = new Map<string, { source: string }>();
  /** Fast tasks that ended within the 350ms placement window: skip chip launch & flight, show notice only. */
  #fastEnded = new Set<string>();
  /** Tasks whose notice has come: over, whatever the list still says. */
  #noticed = new Set<string>();
  /** Finished chips waiting for pi's notice (it may come at once, or after the run if the agent is busy). */
  #awaitingNotice = new Set<string>();
  /** Of those, the ones that stay until seen even if no notice comes (a failure). */
  #keepUntilSeen = new Set<string>();

  constructor(private host: BgTasksHost) {}

  /** Chips showing now: what is running, and what ended while someone was looking. In the order they started. */
  chips: BgTask[] = $derived.by(() => {
    const at = (id: string) => { const i = this.order.indexOf(id); return i < 0 ? Infinity : i; };
    return this.tasks.filter((t) => (t.status === 'running' || this.fresh.includes(t.id))).sort((x, y) => at(x.id) - at(y.id));
  });

  /** The chip goes away without a trace: the person has looked at it. */
  dismiss(id: string) {
    if (this.fresh.includes(id)) this.fresh = this.fresh.filter((x) => x !== id);
  }

  /** The bubble has arrived (or never will be flown to). */
  landed(id: string) {
    if (this.handoffHold.includes(id)) this.handoffHold = this.handoffHold.filter((x) => x !== id);
    this.dismiss(id);
  }

  /** Release any hidden landing chips or held notice bubbles (when leaving the chat view or unmounting BgFlight). */
  flushVisuals() {
    if (this.landing.length) this.landing = [];
    if (this.handoffHold.length) {
      const held = [...this.handoffHold];
      this.handoffHold = [];
      for (const id of held) this.dismiss(id);
    }
  }

  /** A notice that came with history (reload, reconnect, replayed records) is not met live: hand those over now. */
  settleNotices(items: Item[]) {
    for (const i of items) {
      if (i.kind !== 'task' || this.#noticed.has(i.id)) continue;
      if (this.fresh.includes(i.id) || this.#awaitingNotice.has(i.id)) this.taskArrived(i.id, i.status);
    }
  }

  /** pi's notice for a task has reached the conversation. */
  taskArrived(id: string, status?: string) {
    this.#awaitingNotice.delete(id);
    this.#keepUntilSeen.delete(id);
    // pi's notice is the word that the task is over: the polled list can lag behind it.
    this.#noticed.add(id);
    // Fast task (<350ms batch window): never launched a chip, so drop pending launch and show the notice directly.
    if (this.#pending.delete(id)) {
      this.#fastEnded.add(id);
      if (this.landing.includes(id)) this.landing = this.landing.filter((x) => x !== id);
      const task = this.tasks.find((t) => t.id === id);
      if (task?.status === 'running') {
        const ended = (['completed', 'failed', 'killed'].includes(status ?? '') ? status : 'completed') as BgTask['status'];
        this.tasks = this.tasks.map((t) => (t.id === id ? { ...t, status: ended } : t));
      }
      return;
    }
    const task = this.tasks.find((t) => t.id === id);
    const had = this.chips.some((t) => t.id === id);
    if (task?.status === 'running') {
      const ended = (['completed', 'failed', 'killed'].includes(status ?? '') ? status : 'completed') as BgTask['status'];
      this.tasks = this.tasks.map((t) => (t.id === id ? { ...t, status: ended } : t));
      if (had) {
        // Its ending was not seen yet: the chip pops briefly, then flies to the notice.
        this.events = [...this.events.slice(-19), { n: ++this.#bgEventSeq, id, status: ended }];
        if (!this.fresh.includes(id)) this.fresh = [...this.fresh, id];
      }
    }
    if (!had) return;
    if (!this.host.visible()) {
      this.dismiss(id);
      return;
    }
    if (!this.handoffHold.includes(id)) this.handoffHold = [...this.handoffHold, id];
    this.handoffs = [...this.handoffs.slice(-30), { n: ++this.#handoffSeq, id }];
    // Outer safety net only; BgFlight starts its 8s watchdog when this task's flight actually begins.
    this.#timers.timeout(() => this.landed(id), 60_000);
  }

  /** Handle `setStatus('background-tasks', ...)` from pi. */
  onStatus(statusText: string | undefined, replaying: boolean) {
    const next = parseBgStatus(statusText);
    const wasRunning = this.summary.running > 0;
    this.summary = next;
    void this.refresh();
    if (wasRunning && next.running === 0 && !replaying) {
      // Wait briefly: pi usually wakes up (`agent_start`) right away to process the background task result.
      this.#timers.clear(this.#bgDoneTimer);
      this.#bgDoneTimer = this.#timers.timeout(() => {
        if (!this.#timers.disposed && this.summary.running === 0 && this.host.canNotifyIdle()) {
          this.host.notifyDone();
        }
      }, 800);
    }
  }

  onAgentStart() {
    this.#timers.clear(this.#bgDoneTimer);
  }

  onAgentSettled() {
    // Notices held back by the run come now; whatever has none in 10 s was not going to get one.
    for (const id of this.#awaitingNotice) {
      if (!this.#keepUntilSeen.has(id)) {
        this.#timers.timeout(() => { if (this.#awaitingNotice.delete(id)) this.#expire(id); }, 10_000);
      }
    }
  }

  onToolStart(toolCallId: string, toolName: string, replaying: boolean) {
    if (/^(bg_(run|delegate)|codemode)/.test(toolName) && !replaying) {
      this.#launching.set(toolCallId, toolName);
      this.#timers.timeout(() => this.#launching.delete(toolCallId), 60_000);
    }
  }

  onToolEnd(toolCallId: string, toolName: string, details: any, isError: boolean, replaying: boolean) {
    if (/^bg_(run|delegate)/.test(toolName)) {
      this.#launching.delete(toolCallId);
      if (!isError && !replaying) this.#announceLaunch(toolCallId, details?.task);
    } else if (toolName === 'codemode') {
      this.#launching.delete(toolCallId);
      // Whatever the script started is on the list by now: look, and once more for stragglers.
      if (!replaying) {
        void this.refresh();
        this.#timers.timeout(() => void this.refresh(), 1200);
      }
    }
  }

  /** The task list, and what changed in it since last time. While anything runs it asks again every 2 s. */
  async refresh() {
    if (this.#timers.disposed || this.#bgFetching) return;
    this.#bgFetching = true;
    try {
      const list = await api.tasks(this.host.runtimeId);
      if (this.#timers.disposed) return;
      const before = new Map(this.tasks.map((t) => [t.id, t.status]));
      const first = !this.#bgBaseline; // what already ran before this page looked is not news
      this.#bgBaseline = true;
      if (first) this.#remember(orderBatch(list).map((t) => t.id));
      // A task whose notice came is over even while the list still says it runs.
      const fixed = list.map((t) =>
        this.#noticed.has(t.id) && t.status === 'running' ? { ...t, status: (before.get(t.id) ?? 'completed') as BgTask['status'] } : t,
      );
      for (const t of fixed) {
        const was = before.get(t.id);
        if (this.#noticed.has(t.id) || this.#fastEnded.has(t.id)) continue;
        if (t.status !== 'running' && (was === 'running' || (!was && !first))) this.#bgEnded(t);
        else if (!was && !first && t.status === 'running') this.#arrive(t.id);
      }
      // A task the extension just announced may not be in the list yet.
      const young = this.tasks.filter((t) => t.status === 'running' && !list.some((x) => x.id === t.id) && Date.now() - t.startTime < 10_000);
      this.tasks = [...fixed, ...young];
    } catch { /* the next round will retry */ } finally {
      this.#bgFetching = false;
    }
    this.#timers.clear(this.#bgTimer);
    if (!this.#timers.disposed && this.tasks.some((t) => t.status === 'running')) {
      this.#bgTimer = this.#timers.timeout(() => void this.refresh(), 2000);
    }
  }

  #awaitNotice(id: string, keep: boolean) {
    this.#awaitingNotice.add(id);
    if (keep) this.#keepUntilSeen.add(id);
    if (!this.#noticeTimer && !this.#noticeBusy) this.#pollNotice();
    if (keep) return;
    this.#timers.timeout(() => { if (!this.host.running() && this.#awaitingNotice.delete(id)) this.#expire(id); }, 10_000);
    this.#timers.timeout(() => { if (this.#awaitingNotice.delete(id)) this.#expire(id); }, 15 * 60_000);
  }

  #pollNotice() {
    this.#noticeTimer = undefined;
    if (this.#timers.disposed || this.#awaitingNotice.size === 0) return;
    const next = () => {
      this.#noticeBusy = false;
      if (!this.#timers.disposed && this.#awaitingNotice.size) {
        this.#noticeTimer = this.#timers.timeout(() => this.#pollNotice(), 1500);
      }
    };
    const file = this.host.sessionFile();
    if (!file) return next();
    this.#noticeBusy = true;
    api
      .tailSession(file, 'background-task-notification')
      .then(({ lines }) => {
        if (this.#timers.disposed) return;
        for (const line of lines) {
          let rec: any;
          try { rec = JSON.parse(line); } catch { continue; }
          if (rec.type !== 'custom_message' || rec.customType !== 'background-task-notification') continue;
          const id = String(rec.details?.id ?? '');
          if (!id || !this.#awaitingNotice.has(id)) continue;
          const shown = this.host.items().find((i) => i.kind === 'task' && i.id === id);
          if (shown) {
            this.taskArrived(id, shown.kind === 'task' ? shown.status : undefined);
            continue;
          }
          const item = taskItem(rec);
          if (item) {
            this.host.addTaskItem(item);
            this.taskArrived(id, item.kind === 'task' ? item.status : undefined);
          }
        }
      })
      .catch(() => {})
      .finally(next);
  }

  #expire(id: string) {
    if (!this.fresh.includes(id) || this.handoffHold.includes(id)) return;
    if (!this.fading.includes(id)) this.fading = [...this.fading, id];
    this.#timers.timeout(() => {
      this.dismiss(id);
      if (this.fading.includes(id)) this.fading = this.fading.filter((x) => x !== id);
    }, 340);
  }

  #remember(ids: string[]) {
    const fresh = ids.filter((id) => !this.order.includes(id));
    if (fresh.length) this.order = [...this.order, ...fresh];
  }

  #arrive(id: string, source = '') {
    if (this.order.includes(id) || this.#fastEnded.has(id) || this.#noticed.has(id)) return;
    const known = this.#pending.get(id);
    if (known) {
      if (source) known.source = source;
      return;
    }
    this.#pending.set(id, { source: source || [...this.#launching.keys()].at(-1) || '' });
    this.#hold(id);
    if (!this.#pendingSince) this.#pendingSince = Date.now();
    this.#timers.clear(this.#placeTimer);
    // Wait for a quiet moment, but never longer than 1.5 s in all.
    this.#placeTimer = this.#timers.timeout(() => this.#place(), Math.max(0, Math.min(350, 1500 - (Date.now() - this.#pendingSince))));
  }

  #place() {
    const tasks = [...this.#pending.keys()]
      .filter((id) => !this.#fastEnded.has(id) && !this.#noticed.has(id))
      .map((id) => this.tasks.find((t) => t.id === id))
      .filter((t): t is BgTask => !!t && t.status === 'running');
    const ordered = orderBatch(tasks);
    this.#remember(ordered.map((t) => t.id));
    for (const t of ordered) this.#fly(this.#pending.get(t.id)!.source, t.id);
    // A task that left the list or ended meanwhile has nothing to land.
    for (const id of this.#pending.keys()) {
      if (!tasks.some((t) => t.id === id) && this.landing.includes(id)) {
        this.landing = this.landing.filter((x) => x !== id);
      }
    }
    this.#pending.clear();
    this.#pendingSince = 0;
  }

  #hold(id: string) {
    if (!this.landing.includes(id)) this.landing = [...this.landing, id];
    // Never leave a card hidden if nothing is there to land it (another session, a background tab).
    this.#timers.timeout(() => {
      if (this.landing.includes(id)) this.landing = this.landing.filter((x) => x !== id);
    }, 20_000);
  }

  #fly(toolId: string, taskId: string | null) {
    this.launches = [...this.launches.slice(-60), { n: ++this.#launchSeq, toolId, taskId }];
  }

  #bgEnded(t: BgTask) {
    // Fast task (<350ms batch window): skip chip launch/flight completely; only the notice bubble will appear.
    if (this.#pending.delete(t.id)) {
      this.#fastEnded.add(t.id);
      if (this.landing.includes(t.id)) this.landing = this.landing.filter((x) => x !== t.id);
      return;
    }
    if (!this.order.includes(t.id)) {
      // Ended before ever showing a chip (discovered already ended on poll): skip chip celebration/flight.
      this.#fastEnded.add(t.id);
      return;
    }
    this.events = [...this.events.slice(-19), { n: ++this.#bgEventSeq, id: t.id, status: t.status }];
    if (!this.fresh.includes(t.id)) this.fresh = [...this.fresh, t.id];
    this.#awaitNotice(t.id, t.status !== 'completed');
  }

  #announceLaunch(toolId: string, task?: BgTask) {
    if (task?.id) {
      this.tasks = [...this.tasks.filter((t) => t.id !== task.id), { ...task, status: task.status ?? 'running', startTime: task.startTime ?? Date.now() }];
      this.#arrive(task.id, toolId);
    }
    this.#timers.timeout(() => void this.refresh(), 600);
  }

  dispose() {
    this.#awaitingNotice.clear();
    this.#keepUntilSeen.clear();
    this.#launching.clear();
    this.#pending.clear();
    this.#noticed.clear();
    this.#fastEnded.clear();
    this.#timers.dispose();
  }
}
