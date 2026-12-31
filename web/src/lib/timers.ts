// Tracked timeouts and intervals owned by one lifecycle (Chat, Subagents, Live, Editors).
// Calling dispose() cancels every pending timer so disposed sessions never leak work or memory.

export class TimerBag {
  #timeouts = new Set<ReturnType<typeof setTimeout>>();
  #intervals = new Set<ReturnType<typeof setInterval>>();
  #disposed = false;

  get disposed(): boolean {
    return this.#disposed;
  }

  timeout(fn: () => void, ms: number): ReturnType<typeof setTimeout> | undefined {
    if (this.#disposed) return undefined;
    const id = setTimeout(() => {
      this.#timeouts.delete(id);
      if (!this.#disposed) fn();
    }, ms);
    this.#timeouts.add(id);
    return id;
  }

  interval(fn: () => void, ms: number): ReturnType<typeof setInterval> | undefined {
    if (this.#disposed) return undefined;
    const id = setInterval(() => {
      if (!this.#disposed) fn();
    }, ms);
    this.#intervals.add(id);
    return id;
  }

  clear(id: ReturnType<typeof setTimeout> | ReturnType<typeof setInterval> | undefined) {
    if (id === undefined) return;
    clearTimeout(id);
    clearInterval(id);
    this.#timeouts.delete(id as ReturnType<typeof setTimeout>);
    this.#intervals.delete(id as ReturnType<typeof setInterval>);
  }

  dispose() {
    this.#disposed = true;
    for (const id of this.#timeouts) clearTimeout(id);
    for (const id of this.#intervals) clearInterval(id);
    this.#timeouts.clear();
    this.#intervals.clear();
  }
}
