// Assistant streaming state: delta assembly, live TTFT/TPS stopwatch, replayed-message skip guard,
// and debounced partial-JSON tool argument parsing for live file previews. Plain TypeScript so it
// runs directly in unit tests while seamlessly mutating reactive Svelte `$state` items at runtime.

import { partialJson } from './composing.ts';
import type { WireMessage } from './protocol.ts';
import { StreamTimer } from './speed.ts';
import { blocksFromContent, repeatsFailure, type Item, type ToolBlock } from './transcript.ts';

export type AssistantItem = Extract<Item, { kind: 'assistant' }>;

/** The tools whose arguments say what will become of a file. */
const COMPOSED = /^(write|edit|bash)$/;

/** Parse what the model has written so far into a file tool's arguments and reveal its path once whole. */
export function applyPartialArgs(b: ToolBlock, text: string): boolean {
  const v = partialJson(text);
  if (!v || typeof v !== 'object' || Array.isArray(v)) return false;
  const args = v as Record<string, any>;
  b.partial = args;
  const keys = Object.keys(args);
  const lastKey = keys.at(-1) ?? '';
  const path = typeof args.path === 'string' ? args.path : typeof args.file_path === 'string' ? args.file_path : '';
  // The path is whole once another key has started after it.
  if (b.name !== 'bash' && path && !b.args.path && keys.length > 1 && lastKey !== 'path' && lastKey !== 'file_path') {
    b.args = { path };
  }
  return true;
}

export class StreamComposer {
  /** When the request that the next answer is waiting on was made (performance.now()). */
  #ref = 0;
  #timer: StreamTimer | undefined;
  #speedAt = 0;
  #skipTs: number | null = null;
  #disposed = false;
  /** Arguments of the calls being composed, by their content index in the message. */
  #argText = new Map<number, { text: string; timer: ReturnType<typeof setTimeout> | undefined }>();

  markRef(now = performance.now()) {
    this.#ref = now;
  }

  clearSkip() {
    this.#skipTs = null;
  }

  get skipping(): boolean {
    return this.#skipTs != null;
  }

  /** Begin streaming an assistant message. Returns false when this message is a replayed duplicate
      already present in history (events are skipped until its matching `message_end`). */
  startAssistant(ts: number | undefined, items: Item[], replaying: boolean, loading: boolean, now = performance.now()): boolean {
    this.#skipTs = null;
    this.dropArgs();
    if (ts != null && items.some((i) => i.kind === 'assistant' && !i.live && i.ts === ts)) {
      this.#skipTs = ts;
      return false;
    }
    // Only what happens in front of us is timed: replayed history arrives all at once.
    this.#timer = replaying || loading ? undefined : new StreamTimer(this.#ref || now);
    return true;
  }

  /** Consume the skip marker if `ts` matches the replayed message currently being skipped. */
  consumeSkip(ts?: number): boolean {
    if (this.#skipTs != null && this.#skipTs === ts) {
      this.#skipTs = null;
      return true;
    }
    return false;
  }

  /** Apply one `assistantMessageEvent` delta onto the live assistant item. */
  onAssistantEvent(live: AssistantItem, ev: any, outputTokens?: number, now = performance.now()) {
    if (!ev || this.#disposed) return;
    const i: number = ev.contentIndex;
    if (this.#timer && (ev.type === 'text_delta' || ev.type === 'thinking_delta' || ev.type === 'toolcall_delta')) {
      this.#timer.delta(now, typeof ev.delta === 'string' ? ev.delta : '');
      // The line under the answer follows it a few times a second rather than at every token.
      if (now - this.#speedAt > 200) {
        this.#speedAt = now;
        live.speed = this.#timer.snapshot(now, outputTokens ?? ev.partial?.usage?.output);
      }
    }
    switch (ev.type) {
      case 'text_start':
        live.blocks[i] = { type: 'text', text: '' };
        break;
      case 'thinking_start':
        live.blocks[i] = { type: 'thinking', text: '' };
        break;
      case 'text_delta': {
        const b = live.blocks[i] ?? (live.blocks[i] = { type: 'text', text: '' });
        if (b.type === 'text') b.text += ev.delta;
        break;
      }
      case 'thinking_delta': {
        const b = live.blocks[i] ?? (live.blocks[i] = { type: 'thinking', text: '' });
        if (b.type === 'thinking') b.text += ev.delta;
        break;
      }
      case 'text_end': {
        const b = live.blocks[i];
        if (b?.type === 'text') b.text = ev.content;
        break;
      }
      case 'thinking_end': {
        const b = live.blocks[i];
        if (b?.type === 'thinking') b.text = ev.content;
        break;
      }
      case 'toolcall_start':
        live.blocks[i] = { type: 'tool', id: ev.id, name: ev.toolName, args: {}, status: 'pending', output: '', composing: true };
        if (COMPOSED.test(ev.toolName)) this.#argText.set(i, { text: '', timer: undefined });
        break;
      case 'toolcall_delta': {
        const a = this.#argText.get(i);
        if (!a || typeof ev.delta !== 'string') break;
        a.text += ev.delta;
        a.timer ??= setTimeout(() => {
          a.timer = undefined;
          if (this.#disposed) return;
          const b = live.blocks[i];
          if (b?.type === 'tool' && b.composing) applyPartialArgs(b, a.text);
        }, a.text.length > 60_000 ? 250 : 100);
        break;
      }
      case 'toolcall_end': {
        const b = live.blocks[i];
        clearTimeout(this.#argText.get(i)?.timer);
        this.#argText.delete(i);
        if (b?.type === 'tool') {
          b.args = ev.toolCall?.arguments ?? b.args;
          b.composing = false;
          b.partial = undefined;
        }
        break;
      }
    }
  }

  /** Finalize the live assistant item on `message_end` and suppress back-to-back identical empty failures. */
  finishAssistant(live: AssistantItem, m: WireMessage, items: Item[], now = performance.now()) {
    this.dropArgs();
    // Preserve already-applied tool states by id (guarding sparse array holes from out-of-order contentIndex).
    const known = new Map(live.blocks.flatMap((b) => (b && b.type === 'tool' ? [[b.id, b] as const] : [])));
    live.blocks = blocksFromContent(m.content, known);
    live.live = false;
    live.model = m.model;
    live.usage = m.usage;
    live.stop = m.stopReason;
    live.error = m.errorMessage;
    if (m.errorMessage) live.errorAt = Date.now();
    live.ts = m.timestamp ?? live.ts;
    const at = items.indexOf(live);
    if (at > 0 && repeatsFailure(items[at - 1], live)) items.splice(at - 1, 1);
    if (this.#timer) {
      live.speed = this.#timer.finish(now, m.usage?.output);
      this.#timer = undefined;
    }
  }

  dropArgs() {
    for (const a of this.#argText.values()) clearTimeout(a.timer);
    this.#argText.clear();
  }

  dispose() {
    this.#disposed = true;
    this.#timer = undefined;
    this.dropArgs();
  }
}
