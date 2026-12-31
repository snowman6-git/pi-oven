// Pure helpers for session history reconciliation, queue tracking, Baton Touch deduplication,
// and background-task status parsing. No Svelte runes or network access so unit tests run directly.

import type { BatonNote } from './baton.ts';
import type { WireMessage } from './protocol.ts';
import { itemsFromMessages, type Item } from './transcript.ts';
import { stripAnsi } from './util.ts';

/** About how much of a session's history comes at a time (the newest first, older as the reader scrolls up): a long
    session's whole history is megabytes, more than a slow phone link takes in before the connection gives up. */
export const HISTORY_PART = 192 * 1024;

/** The server's answer to a history request: a part of pi's history and where it sits (`ws.rs`, `shape`). */
export type HistoryPart = {
  messages: WireMessage[];
  from?: number;
  total?: number;
  usersBefore?: number;
  firstUser?: string;
  /** What follows the messages this page has. */
  rest?: boolean;
  /** The history no longer starts the same: load its newest part again. */
  reset?: boolean;
};

export interface LiveBaton {
  sig: string;
  note: BatonNote;
  key: number;
  ts: number;
}

export interface QueueState {
  steering: string[];
  followUp: string[];
}

export interface BgSummary {
  running: number;
  failed: number;
  stopped: number;
  done: number;
}

/** A reload gives every item a new key, which would rebuild the whole conversation on screen. Items that are the
    same message as before (same place, kind and time) keep their old key, so only what changed is drawn again. Older
    messages put in front (scrolling up) move the old ones along: they are matched from where the old first one is. */
export function keepKeys(old: Item[], next: Item[]): Item[] {
  const same = (a: Item, b: Item) => a.kind === b.kind && 'ts' in a && 'ts' in b && a.ts != null && a.ts === b.ts;
  const off = old.length && !(next.length && same(old[0], next[0])) ? Math.max(0, next.findIndex((b) => same(old[0], b))) : 0;
  for (let i = 0; i + off < next.length && i < old.length; i++) {
    const a = old[i], b = next[i + off];
    if (!same(a, b)) break;
    (b as { key: number }).key = a.key;
  }
  return next;
}

/** Deterministic signature for matching a live `oven_baton` event against its persisted `oven-baton` note. */
export function batonSig(n: BatonNote): string {
  return JSON.stringify([n.provider ?? null, n.email ?? null, n.model ?? null, n.at ?? null, !!n.back, n.was ?? null]);
}

/** Merge a newly fetched history slice into the currently retained raw messages. */
export function mergeRawHistory(
  current: WireMessage[],
  currentFrom: number,
  msgs: HistoryPart,
): { raw: WireMessage[]; from: number; tookMeta: boolean } {
  if (msgs.rest && msgs.from != null) {
    // Guard against a negative slice when the server returns a window starting earlier than currentFrom.
    const cut = msgs.from - currentFrom;
    if (cut < 0) {
      return { raw: msgs.messages, from: msgs.from, tookMeta: true };
    }
    return { raw: [...current.slice(0, cut), ...msgs.messages], from: currentFrom, tookMeta: false };
  }
  return { raw: msgs.messages, from: msgs.from ?? 0, tookMeta: true };
}

/** Append a freshly finished message to the raw history buffer if not already recorded. */
export function appendRawMessage(raw: WireMessage[], m: WireMessage | undefined): boolean {
  if (!m) return false;
  if (m.role === 'toolResult' && m.toolCallId) {
    if (raw.slice(-16).some((r) => r.role === 'toolResult' && r.toolCallId === m.toolCallId)) return false;
    raw.push(m);
    return true;
  }
  const seen = m.timestamp != null && raw.slice(-8).some((r) => r.timestamp === m.timestamp && r.role === m.role);
  if (seen) return false;
  raw.push(m);
  return true;
}

/** Rebuild conversation items from raw history while retaining unpersisted live baton notes,
    recent client-only notices, and stable item keys across reconnect resyncs. */
export function rebuildItems(
  raw: WireMessage[],
  prevItems: Item[],
  batonLive: LiveBaton[],
): { items: Item[]; batonLive: LiveBaton[] } {
  const next = itemsFromMessages(raw);
  // A Baton Touch line whose note is not in the history yet (pi was busy: it comes with the next turn) stays.
  const inHistory = new Set(next.flatMap((i) => (i.kind === 'baton' ? [batonSig(i.note)] : [])));
  const remainingBaton = batonLive.filter((b) => !inHistory.has(b.sig));
  next.push(...remainingBaton.map((b): Item => ({ kind: 'baton', key: b.key, note: b.note, ts: b.ts })));
  // Keep recent client-only notices (e.g. account switches, loop halts, command output) across reconnect resyncs.
  const lastHistTs = next.reduce((max, i) => (i.ts && i.ts > max ? i.ts : max), 0);
  const notices = prevItems.filter((i): i is Extract<Item, { kind: 'notice' }> => i.kind === 'notice' && (i.ts ?? 0) >= lastHistTs - 5000);
  next.push(...notices);
  return { items: keepKeys(prevItems, next), batonLive: remainingBaton };
}

/** Reconcile the client's queued messages against pi's `pendingMessageCount` (drop oldest extra entries). */
export function trimQueueToPending(queue: QueueState, pendingCount: number | undefined): QueueState {
  if (typeof pendingCount !== 'number') return queue;
  const extra = queue.steering.length + queue.followUp.length - pendingCount;
  if (extra <= 0) return queue;
  const drop = Math.min(extra, queue.steering.length);
  return {
    steering: queue.steering.slice(drop),
    followUp: queue.followUp.slice(extra - drop),
  };
}

/** Drop a user message from steering/followUp once pi delivers it in `message_start`. */
export function removeDeliveredFromQueue(queue: QueueState, text: string): QueueState {
  const trimmed = text.trim();
  if (!trimmed) return queue;
  const i = queue.steering.findIndex((q) => q.trim() === trimmed);
  if (i >= 0) return { steering: queue.steering.filter((_, k) => k !== i), followUp: queue.followUp };
  const j = queue.followUp.findIndex((q) => q.trim() === trimmed);
  if (j >= 0) return { steering: queue.steering, followUp: queue.followUp.filter((_, k) => k !== j) };
  return queue;
}

const BG_RUNNING = /(\d+)\s+running/;
const BG_FAILED = /(\d+)\s+failed/;
const BG_STOPPED = /(\d+)\s+stopped/;
const BG_DONE = /(\d+)\s+done/;

/** Parse pi-background-tasks' status line (e.g. "bg 2 running · 1 failed · 1 done"). */
export function parseBgStatus(statusText: string | undefined): BgSummary {
  const clean = statusText ? stripAnsi(statusText) : '';
  return {
    running: Number(BG_RUNNING.exec(clean)?.[1] ?? 0),
    failed: Number(BG_FAILED.exec(clean)?.[1] ?? 0),
    stopped: Number(BG_STOPPED.exec(clean)?.[1] ?? 0),
    done: Number(BG_DONE.exec(clean)?.[1] ?? 0),
  };
}
