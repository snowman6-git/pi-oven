import { api, auth, forget } from './api';
import { serverUrl } from './settings.svelte';
import { sseParser } from './sse';

export interface EventsCallbacks {
  onEvent: (kind: string) => void;
  onAuthLost: () => void;
}

type ChannelMsg =
  | { type: 'event'; kind: string; from: string }
  | { type: 'auth401'; sent: string | null; from: string }
  | { type: 'wake'; awayMs: number; force: boolean; from: string }
  | { type: 'who'; from: string }
  | { type: 'leader'; from: string }
  | { type: 'bye'; from: string };

const HEARTBEAT_MS = 4_000;
const LEADER_STALE_MS = 12_000;
const ELECT_WAIT_MS = 220;
const SILENCE_MS = 40_000;

/** Coordinates a single `/api/events` SSE connection across all same-origin browser tabs for a server.
    Over plain HTTP/1.1 (local/LAN), browsers cap concurrent connections per origin at 6 across all tabs;
    deduplicating SSE leaves 5 free slots instead of starving tickets and API calls.
    Uses Web Locks (`navigator.locks`) in secure contexts (`localhost`, `127.0.0.1`, HTTPS) and falls back
    to a `BroadcastChannel` leader-election heartbeat on plain HTTP LAN IPs where `navigator.locks` is unavailable. */
export class EventsHub {
  readonly #tabId = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
  #ctl: AbortController | null = null;
  /** Aborts the fallback leader loop when stepping down (separate from `#ctl` so the tab remains a follower). */
  #leaderCtl: AbortController | null = null;
  /** Aborts only the single in-flight fetch attempt inside `#stream` (used by `wake()`). */
  #attemptCtl: AbortController | null = null;
  #bc: BroadcastChannel | null = null;
  #isLeader = false;
  #heard = 0;
  #lastLeaderSeen = 0;
  #heartbeatTimer: ReturnType<typeof setInterval> | undefined;
  #watchLeaderTimer: ReturnType<typeof setInterval> | undefined;
  #electTimer: ReturnType<typeof setTimeout> | undefined;
  #onPageHide: (() => void) | null = null;

  constructor(private cb: EventsCallbacks) {}

  start() {
    if (this.#ctl) return;
    const ctl = new AbortController();
    this.#ctl = ctl;
    this.#heard = Date.now();
    this.#lastLeaderSeen = 0;

    const scope = serverUrl.value || location.origin;
    const bc = typeof BroadcastChannel === 'function' ? new BroadcastChannel(`pi-oven.events:${scope}`) : null;
    this.#bc = bc;
    if (bc) {
      bc.onmessage = (ev: MessageEvent<ChannelMsg>) => this.#onMessage(ev.data, ctl);
    }

    const locks = typeof navigator !== 'undefined' ? navigator.locks : undefined;
    if (bc && typeof locks?.request === 'function') {
      // Secure context: Web Locks guarantees single-leader exclusivity and instant failover on tab close/crash.
      let waited = false;
      const waitMark = setTimeout(() => { waited = true; }, 100);
      void locks
        .request(`pi-oven.sse:${scope}`, { signal: ctl.signal }, async () => {
          clearTimeout(waitMark);
          if (ctl.signal.aborted) return;
          this.#isLeader = true;
          try {
            await this.#stream(ctl, waited);
          } finally {
            this.#isLeader = false;
          }
        })
        .catch(() => { clearTimeout(waitMark); /* aborted via stop() */ });
    } else if (bc) {
      // Plain HTTP LAN IP (`http://192.168.x.x:...`): `navigator.locks` is absent, so elect a leader over BroadcastChannel.
      this.#onPageHide = () => {
        if (this.#isLeader) this.#post({ type: 'bye', from: this.#tabId });
      };
      window.addEventListener('pagehide', this.#onPageHide);
      window.addEventListener('beforeunload', this.#onPageHide);
      this.#startElection(ctl, ELECT_WAIT_MS);
      this.#watchLeaderTimer = setInterval(() => {
        if (ctl.signal.aborted || this.#isLeader) return;
        if (this.#lastLeaderSeen && Date.now() - this.#lastLeaderSeen > LEADER_STALE_MS) {
          this.#lastLeaderSeen = 0;
          this.#startElection(ctl, 80 + Math.floor(Math.random() * 180));
        }
      }, HEARTBEAT_MS);
    } else {
      // Fallback for environments without BroadcastChannel: stream directly.
      this.#isLeader = true;
      void this.#stream(ctl, false).finally(() => {
        this.#isLeader = false;
      });
    }
  }

  stop() {
    if (this.#isLeader && this.#bc) {
      this.#post({ type: 'bye', from: this.#tabId });
    }
    this.#ctl?.abort();
    this.#ctl = null;
    this.#leaderCtl?.abort();
    this.#leaderCtl = null;
    this.#attemptCtl?.abort();
    this.#attemptCtl = null;
    this.#isLeader = false;
    clearTimeout(this.#electTimer);
    clearInterval(this.#heartbeatTimer);
    clearInterval(this.#watchLeaderTimer);
    this.#electTimer = undefined;
    this.#heartbeatTimer = undefined;
    this.#watchLeaderTimer = undefined;
    if (this.#onPageHide) {
      window.removeEventListener('pagehide', this.#onPageHide);
      window.removeEventListener('beforeunload', this.#onPageHide);
      this.#onPageHide = null;
    }
    if (this.#bc) {
      this.#bc.onmessage = null;
      this.#bc.close();
      this.#bc = null;
    }
  }

  /** Page returned from sleep or network changed: restart stream if leader, or ask leader to wake and refresh locally. */
  wake(awayMs = 0, force = false) {
    if (!this.#ctl) {
      this.start();
      this.cb.onEvent('all');
      return;
    }
    if (!force && awayMs < 15_000 && Date.now() - this.#heard < SILENCE_MS) return;
    if (this.#isLeader) {
      // Abort only the inner fetch so we keep leadership while reconnecting cleanly.
      this.#attemptCtl?.abort();
      this.cb.onEvent('all');
      this.#post({ type: 'event', kind: 'all', from: this.#tabId });
    } else {
      this.#post({ type: 'wake', awayMs, force, from: this.#tabId });
      this.cb.onEvent('all');
    }
  }

  #post(msg: ChannelMsg) {
    try { this.#bc?.postMessage(msg); } catch { /* channel closed */ }
  }

  #onMessage(msg: ChannelMsg | null | undefined, ctl: AbortController) {
    if (!msg || msg.from === this.#tabId || ctl.signal.aborted) return;
    switch (msg.type) {
      case 'event':
        this.#heard = Date.now();
        this.#lastLeaderSeen = Date.now();
        this.cb.onEvent(msg.kind);
        break;
      case 'auth401':
        if (!msg.sent || auth.token === msg.sent) {
          forget(msg.sent);
          this.stop();
          this.cb.onAuthLost();
        }
        break;
      case 'wake':
        if (this.#isLeader) this.wake(msg.awayMs, msg.force);
        break;
      case 'who':
        if (this.#isLeader) this.#post({ type: 'leader', from: this.#tabId });
        break;
      case 'leader':
        this.#lastLeaderSeen = Date.now();
        this.#heard = Date.now();
        clearTimeout(this.#electTimer);
        this.#electTimer = undefined;
        // Deterministic tie-breaker if two tabs became leader simultaneously: smaller tabId wins.
        if (this.#isLeader && msg.from < this.#tabId) {
          this.#stepDown();
        }
        break;
      case 'bye':
        if (!this.#isLeader) {
          this.#lastLeaderSeen = 0;
          this.#startElection(ctl, 50 + Math.floor(Math.random() * 160));
        }
        break;
    }
  }

  #startElection(ctl: AbortController, waitMs: number) {
    clearTimeout(this.#electTimer);
    this.#post({ type: 'who', from: this.#tabId });
    this.#electTimer = setTimeout(() => {
      this.#electTimer = undefined;
      if (ctl.signal.aborted || this.#isLeader || this.#lastLeaderSeen) return;
      this.#becomeFallbackLeader(ctl);
    }, waitMs);
  }

  #becomeFallbackLeader(ctl: AbortController) {
    this.#isLeader = true;
    const leaderCtl = new AbortController();
    const onStop = () => leaderCtl.abort();
    ctl.signal.addEventListener('abort', onStop, { once: true });
    this.#leaderCtl = leaderCtl;
    this.#post({ type: 'leader', from: this.#tabId });
    clearInterval(this.#heartbeatTimer);
    this.#heartbeatTimer = setInterval(() => {
      if (leaderCtl.signal.aborted || !this.#isLeader) return;
      this.#post({ type: 'leader', from: this.#tabId });
    }, HEARTBEAT_MS);
    void this.#stream(leaderCtl, false).finally(() => {
      ctl.signal.removeEventListener('abort', onStop);
      clearInterval(this.#heartbeatTimer);
      this.#heartbeatTimer = undefined;
      if (this.#leaderCtl === leaderCtl) this.#leaderCtl = null;
      this.#isLeader = false;
    });
  }

  #stepDown() {
    this.#isLeader = false;
    clearInterval(this.#heartbeatTimer);
    this.#heartbeatTimer = undefined;
    this.#leaderCtl?.abort();
    this.#leaderCtl = null;
  }

  async #stream(ctl: AbortController, announceOnOpen: boolean) {
    let first = !announceOnOpen;
    let retry = 0;
    while (!ctl.signal.aborted) {
      const one = new AbortController();
      const stop = () => one.abort();
      ctl.signal.addEventListener('abort', stop);
      this.#attemptCtl = one;
      this.#heard = Date.now();
      const watch = setInterval(() => { if (Date.now() - this.#heard > SILENCE_MS) one.abort(); }, 5000);
      try {
        const sent = auth.token;
        const res = await api.eventsStream(one.signal);
        if (res.status === 401) {
          forget(sent);
          this.#post({ type: 'auth401', sent, from: this.#tabId });
          this.stop();
          this.cb.onAuthLost();
          return;
        }
        if (!res.ok || !res.body) throw new Error(String(res.status));
        this.#heard = Date.now();
        retry = 0;
        if (!first) {
          this.cb.onEvent('all');
          this.#post({ type: 'event', kind: 'all', from: this.#tabId });
        }
        first = false;
        const feed = sseParser();
        const dec = new TextDecoder();
        const reader = res.body.getReader();
        for (;;) {
          const { done, value } = await reader.read();
          if (done) break;
          this.#heard = Date.now();
          for (const data of feed(dec.decode(value, { stream: true }))) {
            try {
              const kind = JSON.parse(data).type;
              if (typeof kind === 'string') {
                this.cb.onEvent(kind);
                this.#post({ type: 'event', kind, from: this.#tabId });
              }
            } catch { /* not ours */ }
          }
        }
      } catch { /* dropped or aborted: retry below */ } finally {
        clearInterval(watch);
        ctl.signal.removeEventListener('abort', stop);
        if (this.#attemptCtl === one) this.#attemptCtl = null;
      }
      if (ctl.signal.aborted) return;
      await new Promise<void>((resolve) => {
        const timer = setTimeout(() => { ctl.signal.removeEventListener('abort', done); resolve(); }, Math.min(30_000, 1000 * 2 ** retry++));
        const done = () => { clearTimeout(timer); resolve(); };
        ctl.signal.addEventListener('abort', done, { once: true });
      });
    }
  }
}
