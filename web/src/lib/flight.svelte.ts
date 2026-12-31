// Per-session DOM anchor registry for orb flights (background tasks and subagent runs).
// Keeps every anchor scoped strictly to its own Chat instance so inert previews (Settings → Theme)
// or other DOM regions can never hijack or collide with live orb flights.

const REFLOW_KINDS = new Set(['bg-chip', 'bg-stack', 'sa-chip', 'sa-group', 'sa-tray']);

export class FlightAnchors {
  #nodes = new Map<string, HTMLElement>();
  #kinds = new Map<string, string>();
  /** True while BgFlight is mounted for this chat (guards fallback hold timers). */
  mounted = false;

  register(key: string, kind: string, node: HTMLElement) {
    this.#nodes.set(key, node);
    this.#kinds.set(key, kind);
  }

  unregister(key: string, node: HTMLElement) {
    if (this.#nodes.get(key) === node) {
      this.#nodes.delete(key);
      this.#kinds.delete(key);
    }
  }

  get(kind: string, id = ''): HTMLElement | null {
    const key = id ? `${kind}:${id}` : kind;
    const el = this.#nodes.get(key);
    if (!el) return null;
    if (!el.isConnected) {
      this.#nodes.delete(key);
      this.#kinds.delete(key);
      return null;
    }
    return el;
  }

  reflowTargets(): HTMLElement[] {
    const out: HTMLElement[] = [];
    for (const [key, el] of this.#nodes) {
      if (!el.isConnected) {
        this.#nodes.delete(key);
        this.#kinds.delete(key);
        continue;
      }
      if (REFLOW_KINDS.has(this.#kinds.get(key) ?? '')) out.push(el);
    }
    return out;
  }

  clear() {
    this.#nodes.clear();
    this.#kinds.clear();
    this.mounted = false;
  }
}

export interface AnchorSpec {
  flight?: FlightAnchors;
  kind: string;
  id?: string | number;
}

const keyOf = (s: AnchorSpec) => (s.id !== undefined && s.id !== '' ? `${s.kind}:${s.id}` : s.kind);

/** Svelte action: registers `node` into its Chat's `FlightAnchors` registry. */
export function flightAnchor(node: HTMLElement, spec: AnchorSpec) {
  let cur = spec;
  const attach = (s: AnchorSpec) => s.flight?.register(keyOf(s), s.kind, node);
  const detach = (s: AnchorSpec) => s.flight?.unregister(keyOf(s), node);
  attach(cur);
  return {
    update(next: AnchorSpec) {
      if (cur.flight === next.flight && cur.kind === next.kind && cur.id === next.id) return;
      detach(cur);
      cur = next;
      attach(cur);
    },
    destroy() {
      detach(cur);
    },
  };
}
