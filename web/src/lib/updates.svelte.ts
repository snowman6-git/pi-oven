// pi-oven self-update and pi/package update state, polling, dismissal, and apply flows.

import { api, type OvenStatus, type UpdateOffer, type UpdateTarget } from './api';
import { t } from './i18n';

function load<T>(key: string, fallback: T): T {
  try { const v = localStorage.getItem(key); return v == null ? fallback : (JSON.parse(v) as T); } catch { return fallback; }
}
function save(key: string, v: unknown) {
  try { localStorage.setItem(key, JSON.stringify(v)); } catch { /* private mode */ }
}

export interface UpdatesHost {
  isReady(): boolean;
  ask(opts: { title: string; body?: string; items?: string[]; confirm: string; danger?: boolean }): Promise<boolean>;
}

export class UpdatesController {
  /** Updates for pi and its packages (pi-updater's prompt, answered by the server), shown in the session list. */
  updates = $state<{ offer: UpdateOffer | null; running: boolean; result: { ok: boolean; output: string } | null }>({ offer: null, running: false, result: null });
  /** The newest pi-oven build the server knows of (its own background check). */
  oven = $state<OvenStatus | null>(null);
  /** A pi/package update whose card was closed: hidden until the offer changes (a newer pi, other packages). */
  piDismissed = $state<string | null>(load<string | null>('pi-oven.pi-dismissed', null));
  /** A build whose notice was closed: not shown again until a newer one. */
  ovenDismissed = $state<string | null>(load<string | null>('pi-oven.oven-dismissed', null));
  ovenPhase = $state<'idle' | 'applying' | 'restarting' | 'failed'>('idle');
  ovenError = $state('');

  #watching = false;

  constructor(private host: UpdatesHost) {}

  get piOfferKey(): string | null {
    const o = this.updates.offer;
    return o ? JSON.stringify([o.pi?.[1] ?? null, [...o.extensions].sort()]) : null;
  }

  dismissPi() {
    this.piDismissed = this.piOfferKey;
    save('pi-oven.pi-dismissed', this.piDismissed);
  }

  dismissOven() {
    this.ovenDismissed = this.oven?.latest ?? null;
    save('pi-oven.oven-dismissed', this.ovenDismissed);
  }

  get ovenNotice(): boolean {
    const o = this.oven;
    return this.ovenPhase !== 'idle' || (!!o?.available && o.latest !== this.ovenDismissed);
  }

  /** Start background polling for pi-oven and pi/package updates once per page lifetime. */
  watch() {
    if (this.#watching) return;
    this.#watching = true;
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden && this.host.isReady()) void this.refresh();
    });
    setInterval(() => {
      if (!document.hidden && this.host.isReady()) void this.refresh();
    }, 15 * 60_000);
  }

  async refresh() {
    try {
      const s = await api.updates();
      this.updates.offer = s.offer;
      this.updates.running = s.running;
    } catch { /* an older server has no /api/update */ }
    try {
      this.oven = await api.ovenStatus();
    } catch { /* an older server cannot update itself */ }
  }

  /** Replace pi-oven with the newest release and restart it (same arguments); the page reloads when it is back. */
  async ovenUpdate(confirm = true) {
    if (this.ovenPhase === 'applying' || this.ovenPhase === 'restarting') return;
    const o = this.oven;
    if (confirm) {
      const ok = await this.host.ask({
        title: t('oven.askTitle'),
        body: t('oven.askBody'),
        items: o?.latest ? [`${o.current ?? '?'} → ${o.latest}`] : [],
        confirm: t('oven.apply'),
      });
      if (!ok) return;
    }
    this.ovenPhase = 'applying';
    this.ovenError = '';
    const before = (await api.info().catch(() => null))?.build ?? null;
    let want: string;
    try {
      want = (await api.ovenApply()).latest;
    } catch (e) {
      this.ovenError = e instanceof Error ? e.message : String(e);
      this.ovenPhase = 'failed';
      return;
    }
    this.ovenPhase = 'restarting';
    // A restart takes well under a second: a different build answering is the sign (an older release says none).
    const end = Date.now() + 90_000;
    while (Date.now() < end) {
      await new Promise((r) => setTimeout(r, 700));
      const now = await api.info().catch(() => null);
      if (now && (now.build === want || (now.build ?? null) !== before)) {
        location.reload();
        return;
      }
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
      await this.refresh();
    }
  }
}
