// Explicit LIFO overlay stack synchronized with browser history so hardware Back on mobile always closes the newest
// open surface (popover, context menu, dialog, drawer, fullscreen file) without macrotask double-pops, async
// history.go/pushState races, or reverting `?r=` URL updates when selecting a session from a drawer.
import { untrack } from 'svelte';

interface Entry {
  readonly id: string;
  readonly close: () => void;
}

const pageTag = Math.random().toString(36).slice(2, 8);

class OverlayStack {
  #entries: Entry[] = [];
  /** How many history entries we have pushed above the base entry and not yet popped. */
  #historyDepth = 0;
  /** Number of programmatic `history.go(-k)` calls whose `popstate` has not yet fired. */
  #pendingBacks = 0;
  #scheduled = false;
  /** Latest session URL requested by `app.select()`, re-applied once overlay unwind settles so `?r=` never reverts. */
  #desiredUrl: string | null = null;

  /** Register an open overlay surface. Call inside an `$effect` and return its cleanup function. */
  track(id: string, close: () => void): () => void {
    const entry: Entry = { id, close };
    untrack(() => {
      this.#entries.push(entry);
      this.#scheduleReconcile();
    });
    return () => {
      untrack(() => {
        const i = this.#entries.lastIndexOf(entry);
        if (i >= 0) {
          this.#entries.splice(i, 1);
          this.#scheduleReconcile();
        }
      });
    };
  }

  /** Keep the page URL (`?r=...`) in sync even when an overlay drawer is closing in the same turn. */
  setUrl(url: URL | string) {
    const href = String(url);
    this.#desiredUrl = href;
    if (this.#pendingBacks === 0) {
      try {
        history.replaceState(history.state, '', href);
      } catch { /* ignore restricted history environments */ }
    }
  }

  /** Window `popstate` handler: handles both programmatic unwinds and user Back presses. */
  handlePopState = () => {
    if (this.#pendingBacks > 0) {
      this.#pendingBacks--;
      this.#applyDesiredUrl();
      if (this.#pendingBacks === 0) this.#reconcile();
      return;
    }
    this.#applyDesiredUrl();
    if (this.#entries.length > 0) {
      // Remove synchronously BEFORE invoking close() so async dialog `onclose` or `$effect` cleanups
      // see entries.length === historyDepth and never issue a second history.go(-1).
      const top = this.#entries.pop()!;
      this.#historyDepth = Math.max(0, this.#historyDepth - 1);
      try {
        top.close();
      } catch { /* never leave history state corrupted if a close callback throws */ }
      this.#scheduleReconcile();
    } else if (this.#historyDepth > 0) {
      this.#historyDepth = Math.max(0, this.#historyDepth - 1);
    }
  };

  #applyDesiredUrl() {
    if (!this.#desiredUrl) return;
    if (location.href !== this.#desiredUrl) {
      try {
        history.replaceState(history.state, '', this.#desiredUrl);
      } catch { /* ignore */ }
    }
  }

  #scheduleReconcile() {
    if (this.#scheduled) return;
    this.#scheduled = true;
    queueMicrotask(() => {
      this.#scheduled = false;
      this.#reconcile();
    });
  }

  #reconcile() {
    // Wait for any in-flight programmatic `history.go(-k)` to finish delivering its `popstate`
    // before mutating history again; `handlePopState` re-enters `#reconcile()` once settled.
    if (this.#pendingBacks > 0) return;
    const want = this.#entries.length;
    if (want > this.#historyDepth) {
      const targetUrl = this.#desiredUrl ?? location.href;
      for (let i = this.#historyDepth; i < want; i++) {
        history.pushState({ __piOvenOverlay: pageTag, depth: i + 1 }, '', targetUrl);
      }
      this.#historyDepth = want;
    } else if (want < this.#historyDepth) {
      const delta = this.#historyDepth - want;
      this.#historyDepth = want;
      this.#pendingBacks++;
      history.go(-delta);
    } else {
      this.#applyDesiredUrl();
    }
  }
}

export const overlays = new OverlayStack();
