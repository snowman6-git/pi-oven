<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { ring } from '../lib/ring';
  import type { Chat } from '../lib/chat.svelte';
  import { beep, type Beep } from '../lib/notify';

  let { chat }: { chat: Chat } = $props();
  let layer: HTMLElement;

  type P = { x: number; y: number };
  const TOTAL = 820;          // ms from pop to landing
  const POP = 0.24;           // share of the time spent popping out of the tool row
  const CELEBRATE_MS = 350;   // crisp celebration pop before return flight (A4)
  const HANDOFF_GUARD_MS = 8000;

  const ease = {
    outBack: (t: number) => { const c = 1.9; return 1 + (c + 1) * (t - 1) ** 3 + c * (t - 1) ** 2; },
    inOut: (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - (-2 * t + 2) ** 3 / 2),
  };
  const bez = (a: P, c: P, b: P, t: number): P => ({
    x: (1 - t) ** 2 * a.x + 2 * (1 - t) * t * c.x + t * t * b.x,
    y: (1 - t) ** 2 * a.y + 2 * (1 - t) * t * c.y + t * t * b.y,
  });
  const mid = (r: DOMRect): P => ({ x: r.left + r.width / 2, y: r.top + r.height / 2 });
  const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

  const calm = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
  const visible = () => alive && chat.chatVisible && !document.hidden;
  const canAnimate = () => visible() && !!layer && !calm();
  const sound = (kind: Beep) => { if (visible()) beep(kind); };

  const flight = $derived(chat.flight);
  const sa = $derived(chat.sa);

  // ── Per-session anchor lookups (zero global document.querySelector collisions) ──
  const scrollerRect = () => flight.get('scroller')?.getBoundingClientRect() ?? null;
  const composerRect = () => flight.get('composer')?.getBoundingClientRect() ?? null;
  const toolEl = (toolId: string) => (toolId ? flight.get('tool', toolId) : null);
  const bgChipOf = (taskId: string | null) => (taskId ? flight.get('bg-chip', taskId) : null);
  const bgStackOf = () => flight.get('bg-stack');
  const bgHome = (taskId: string | null) => bgChipOf(taskId) ?? (taskId ? bgStackOf() : null);
  const saChipOf = (id: string) => flight.get('sa-chip', id);
  const saHome = (id: string) => saChipOf(id) ?? flight.get('sa-group') ?? flight.get('sa-tray');

  function sourcePoint(toolId: string): P | null {
    const sc = scrollerRect();
    const dot = toolEl(toolId)?.querySelector('.dot')?.getBoundingClientRect();
    if (dot && dot.width && sc && dot.bottom > sc.top && dot.top < sc.bottom) return mid(dot);
    return sc ? { x: sc.left + sc.width / 2, y: sc.bottom - 24 } : null;
  }

  function bgTarget(taskId: string | null): P | null {
    const el = bgHome(taskId);
    const dot = (el === bgStackOf() ? el : el?.querySelector('.dot'))?.getBoundingClientRect();
    if (dot && dot.width) return mid(dot);
    const c = composerRect();
    return c ? { x: c.left + 19, y: c.top - 23 } : null;
  }

  function saTarget(id: string): P | null {
    const el = saHome(id);
    const r = (el?.querySelector('.dot') ?? el)?.getBoundingClientRect();
    if (r && r.width) return mid(r);
    const c = composerRect();
    return c ? { x: c.left + 28, y: c.top - 23 } : null;
  }

  /** Wait up to 2 animation frames for a freshly rendered notice element to register & lay out. */
  async function waitForNode(lookup: () => HTMLElement | null): Promise<HTMLElement | null> {
    await tick();
    for (let i = 0; i < 3; i++) {
      if (!alive) return null;
      const el = lookup();
      if (el && el.getBoundingClientRect().width > 0) return el;
      await new Promise<void>((r) => requestAnimationFrame(() => r()));
    }
    return lookup();
  }

  /** Clamp a chat target point to the visible .scroller viewport edge when scrolled up (A4). */
  function chatDestPoint(lookup: () => HTMLElement | null, centerDot = false): P | null {
    const sc = scrollerRect();
    const r = lookup()?.getBoundingClientRect();
    if (r && r.width) {
      const rawX = centerDot ? r.left + r.width / 2 : r.left + 20;
      const rawY = r.top + r.height / 2;
      if (sc && sc.width && sc.height) {
        return {
          x: clamp(rawX, sc.left + 20, sc.right - 20),
          y: clamp(rawY, sc.top + 22, sc.bottom - 22),
        };
      }
      return { x: rawX, y: rawY };
    }
    if (sc && sc.width && sc.height) {
      return { x: sc.left + Math.min(80, sc.width / 2), y: sc.bottom - 22 };
    }
    return null;
  }

  /** An ember arcing from `from` to `to()` (queried each frame), clamped strictly inside the viewport. */
  function ember(from: P, to: () => P | null, total: number, rise: number): Promise<void> {
    return new Promise((done) => {
      const first = to();
      if (!first || !canAnimate()) return done();
      const el = document.createElement('div');
      el.className = 'ember';
      layer.append(el);
      el.style.transform = `translate(${from.x - 4}px, ${from.y - 4}px)`;
      const pad = 18;
      const popAt: P = {
        x: clamp(from.x + (first.x - from.x) * 0.05 - 10, pad, Math.max(pad, window.innerWidth - pad)),
        y: clamp(from.y - rise, pad, Math.max(pad, window.innerHeight - pad)),
      };
      const t0 = performance.now();
      let lastTrail: P | null = null;

      const trail = (p: P, size: number) => {
        if (!alive || !layer) return;
        const d = document.createElement('div');
        d.className = 'spark';
        d.style.cssText = `left:${p.x - size / 2}px;top:${p.y - size / 2}px;width:${size}px;height:${size}px`;
        layer.append(d);
        setTimeout(() => d.remove(), 420);
      };

      const frame = (now: number) => {
        if (!alive || !layer || !chat.chatVisible || document.hidden) { el.remove(); return done(); }
        const end = to();
        const k = Math.max(0, Math.min(1, (now - t0) / total));
        if (!end) { el.remove(); return done(); }

        let pos: P, scale: number;
        if (k < POP) {
          const u = ease.outBack(k / POP);
          pos = { x: from.x + (popAt.x - from.x) * u, y: from.y + (popAt.y - from.y) * u };
          scale = 1 + 1.3 * u;
        } else {
          const u = ease.inOut((k - POP) / (1 - POP));
          const maxRight = Math.max(pad, window.innerWidth - pad);
          const rawCx = Math.max(popAt.x, end.x) + 64;
          // Curve right when there is room; otherwise curve inward left so narrow phones never clip the arc.
          const cx = rawCx <= maxRight ? rawCx : clamp(Math.min(popAt.x, end.x) - 56, pad, maxRight);
          const cy = clamp((popAt.y + end.y) / 2 - 28, pad, Math.max(pad, window.innerHeight - pad));
          pos = bez(popAt, { x: cx, y: cy }, end, u);
          scale = 2.3 - 1.3 * u;
        }
        el.style.transform = `translate(${pos.x - 4}px, ${pos.y - 4}px) scale(${scale})`;
        if (k > 0.12 && k < 0.96) {
          const size = 5 + 3 * Math.min(1, scale - 1);
          if (!lastTrail) { lastTrail = pos; trail(pos, size); }
          else {
            const dx = pos.x - lastTrail.x, dy = pos.y - lastTrail.y, dist = Math.hypot(dx, dy);
            const n = Math.min(3, Math.floor(dist / 7));
            for (let i = 1; i <= n; i++) trail({ x: lastTrail.x + (dx * i) / n, y: lastTrail.y + (dy * i) / n }, size);
            if (n) lastTrail = pos;
          }
        }

        if (k < 1) requestAnimationFrame(frame);
        else { el.remove(); done(); }
      };
      requestAnimationFrame(frame);
    });
  }

  /** FLIP-reflow sibling chips belonging strictly to this Chat session. */
  async function reflow(change: () => void) {
    const targets = flight.reflowTargets();
    const before = new Map(targets.map((e) => [e, e.getBoundingClientRect()]));
    change();
    await tick();
    if (!canAnimate()) return;
    for (const [el, was] of before) {
      if (!el.isConnected) continue;
      const now = el.getBoundingClientRect();
      const dx = was.left - now.left, dy = was.top - now.top;
      if (Math.abs(dx) < 1 && Math.abs(dy) < 1) continue;
      el.animate([{ transform: `translate(${dx}px, ${dy}px)` }, { transform: 'none' }], { duration: 220, easing: 'cubic-bezier(0.22, 1, 0.36, 1)' });
    }
  }

  function landChip(el: HTMLElement | null, isStackOrTray: boolean) {
    if (el) sound('bg-card');
    if (!el || !canAnimate()) return;
    el.animate(
      isStackOrTray
        ? [{ transform: 'scale(1)' }, { transform: 'scale(1.16)', offset: 0.4 }, { transform: 'scale(0.96)', offset: 0.7 }, { transform: 'scale(1)' }]
        : [{ transform: 'scale(0.55)', opacity: 0 }, { transform: 'scale(1.14)', opacity: 1, offset: 0.55 }, { transform: 'scale(1)', opacity: 1 }],
      { duration: 480, easing: 'cubic-bezier(0.3, 1.5, 0.5, 1)' },
    );
  }

  async function runLaunch(kind: 'bg' | 'sa', toolId: string, taskId: string | null, total: number) {
    await tick();
    const finish = () => {
      if (kind === 'bg') {
        if (taskId) chat.bgLanding = chat.bgLanding.filter((x) => x !== taskId);
        const el = bgHome(taskId);
        landChip(el, !!el && el === bgStackOf());
      } else {
        sa.landing = sa.landing.filter((x) => x !== toolId);
        const el = saHome(toolId);
        landChip(el, !!el && el !== saChipOf(toolId));
      }
    };
    const from = sourcePoint(toolId);
    const getTo = kind === 'bg' ? () => bgTarget(taskId) : () => saTarget(toolId);
    if (!from || !getTo() || !canAnimate()) {
      finish();
      return;
    }
    sound('bg-start');
    await ember(from, getTo, total, 40);
    finish();
  }

  async function runCelebrate(kind: 'bg' | 'sa', id: string, status: string) {
    await tick();
    const el = kind === 'bg' ? bgChipOf(id) : saHome(id);
    if (!el || !canAnimate()) return;
    const ok = kind === 'bg' ? status === 'completed' : status === 'done';
    if (kind === 'bg' || el === saChipOf(id)) sound(ok ? 'bg-done' : 'bg-stop');
    const css = getComputedStyle(document.documentElement);
    const tone = (ok ? css.getPropertyValue('--ok') : css.getPropertyValue('--bad')).trim() || 'currentColor';
    const isTray = kind === 'sa' && el === flight.get('sa-tray');
    ring(el, tone, 12, CELEBRATE_MS + 180, isTray ? 0.55 : 0.6);
    const anim = el.animate(
      isTray
        ? [{ transform: 'scale(1)' }, { transform: 'scale(1.035)', offset: 0.38 }, { transform: 'scale(0.99)', offset: 0.72 }, { transform: 'scale(1)' }]
        : [{ transform: 'scale(1)' }, { transform: 'scale(1.2)', offset: 0.35 }, { transform: 'scale(0.95)', offset: 0.68 }, { transform: 'scale(1)' }],
      { duration: CELEBRATE_MS, easing: 'cubic-bezier(0.3, 1.4, 0.5, 1)' },
    );
    await anim.finished.catch(() => {});
  }

  async function runHandoff(kind: 'bg' | 'sa', id: string, key: number | null) {
    const destLookup =
      kind === 'bg'
        ? () => flight.get('task-notice', id)
        : () => (key != null ? flight.get('sa-notice', String(key)) : toolEl(id)?.querySelector<HTMLElement>('.dot') ?? null);
    const centerDot = kind === 'sa' && key == null;

    let done = false;
    const arrive = async () => {
      if (done) return;
      done = true;
      clearTimeout(guard);
      const targetEl = destLookup();
      if (targetEl) sound('bg-bubble');
      if (kind === 'bg') chat.landed(id);
      else sa.landed(id, key);
      // Wait for Svelte microtask to remove `.hold`, then attach animation synchronously BEFORE paint (zero 1-frame flash).
      await tick();
      const el = destLookup();
      if (el && canAnimate()) {
        el.animate(
          [{ transform: 'scale(0.62)', opacity: 0 }, { transform: 'scale(1.06)', opacity: 1, offset: 0.55 }, { transform: 'scale(1)', opacity: 1 }],
          { duration: 480, easing: 'cubic-bezier(0.3, 1.5, 0.5, 1)' },
        );
      }
    };

    // Start the 8s safety timeout when THIS flight actually begins (not when enqueued behind a burst).
    const guard = setTimeout(() => void arrive(), HANDOFF_GUARD_MS);

    try {
      await waitForNode(destLookup);
      const chip = kind === 'bg' ? bgChipOf(id) : saChipOf(id);
      const from = kind === 'bg'
        ? (() => {
            const dot = chip?.querySelector('.dot')?.getBoundingClientRect();
            if (dot && dot.width) return mid(dot);
            const st = bgStackOf()?.getBoundingClientRect();
            return st && st.width ? mid(st) : null;
          })()
        : saTarget(id);
      const destPoint = chatDestPoint(destLookup, centerDot);
      if (!canAnimate() || !from || !destPoint) {
        await arrive();
        return;
      }
      if (chip) {
        const rect = chip.getBoundingClientRect();
        const ghost = chip.cloneNode(true) as HTMLElement;
        ghost.removeAttribute('data-bg-chip');
        ghost.removeAttribute('data-sa-chip');
        ghost.style.cssText = `position:fixed;left:${rect.left}px;top:${rect.top}px;width:${rect.width}px;height:${rect.height}px;margin:0;pointer-events:none;transform-origin:${from.x - rect.left}px ${from.y - rect.top}px`;
        layer.append(ghost);
        await reflow(() => (kind === 'bg' ? chat.dismissBg(id) : sa.dismiss(id)));
        const collapse = ghost.animate([{ transform: 'scale(1)', opacity: 1 }, { transform: 'scale(0.06)', opacity: 0 }], { duration: 180, easing: 'ease-in', fill: 'forwards' });
        await collapse.finished.catch(() => {});
        ghost.remove();
      } else {
        await reflow(() => (kind === 'bg' ? chat.dismissBg(id) : sa.dismiss(id)));
      }
      await ember(from, () => chatDestPoint(destLookup, centerDot), 600, 26);
      await arrive();
    } finally {
      clearTimeout(guard);
    }
  }

  // ── Unified serialized FlightCoordinator loop ──
  type LaunchJob = { kind: 'bg' | 'sa'; toolId: string; taskId: string | null };
  type CelebrateJob = { kind: 'bg' | 'sa'; id: string; status: string };
  type HandoffJob = { kind: 'bg' | 'sa'; id: string; key: number | null };

  let alive = true;
  let running = false;
  const launches: LaunchJob[] = [];
  const celebrations: CelebrateJob[] = [];
  const handoffs: HandoffJob[] = [];

  function flushPendingHandoffs() {
    launches.length = 0;
    celebrations.length = 0;
    for (const h of handoffs.splice(0)) {
      if (h.kind === 'bg') chat.landed(h.id);
      else sa.landed(h.id, h.key);
    }
  }

  async function drain() {
    if (running || !alive) return;
    running = true;
    try {
      while (alive) {
        if (launches.length) {
          const job = launches.shift()!;
          const speed = Math.max(280, TOTAL - 85 * launches.length);
          await runLaunch(job.kind, job.toolId, job.taskId, speed);
          if (launches.length && alive) await new Promise((r) => setTimeout(r, 80));
          continue;
        }
        if (celebrations.length) {
          const job = celebrations.shift()!;
          await runCelebrate(job.kind, job.id, job.status);
          continue;
        }
        if (handoffs.length) {
          const job = handoffs.shift()!;
          await runHandoff(job.kind, job.id, job.key);
          continue;
        }
        break;
      }
    } finally {
      running = false;
    }
  }

  onMount(() => {
    chat.flight.mounted = true;
    const played = chat.played;
    const flown = new Set(chat.bgLaunches.filter((l) => l.n <= played.launch).map((l) => l.taskId));
    if (chat.bgLanding.some((id) => flown.has(id))) chat.bgLanding = chat.bgLanding.filter((id) => !flown.has(id));
    for (const h of chat.bgHandoffs) if (h.n <= played.handoff && chat.bgHandoffHold.includes(h.id)) chat.landed(h.id);
    const saFlown = new Set(sa.launches.filter((l) => l.n <= played.saLaunch).map((l) => l.toolId));
    if (sa.landing.some((id) => saFlown.has(id))) sa.landing = sa.landing.filter((id) => !saFlown.has(id));
    for (const h of sa.handoffs) if (h.n <= played.saHand && h.key != null && sa.hold.includes(h.key)) sa.landed(h.id, h.key);
    return () => {
      alive = false;
      chat.flight.mounted = false;
      flushPendingHandoffs();
      chat.flushFlightVisuals();
    };
  });

  // Leaving the chat view (editor tab or full-file) suppresses flights/sounds and releases held bubbles immediately (A4).
  $effect(() => {
    if (!chat.chatVisible) {
      flushPendingHandoffs();
      chat.flushFlightVisuals();
    }
  });

  $effect(() => {
    for (const l of chat.bgLaunches) {
      if (l.n <= chat.played.launch) continue;
      chat.played.launch = l.n;
      launches.push({ kind: 'bg', toolId: l.toolId, taskId: l.taskId });
    }
    void drain();
  });

  $effect(() => {
    for (const ev of chat.bgEvents) {
      if (ev.n <= chat.played.event) continue;
      chat.played.event = ev.n;
      celebrations.push({ kind: 'bg', id: ev.id, status: ev.status });
    }
    void drain();
  });

  $effect(() => {
    for (const h of chat.bgHandoffs) {
      if (h.n <= chat.played.handoff) continue;
      chat.played.handoff = h.n;
      handoffs.push({ kind: 'bg', id: h.id, key: null });
    }
    void drain();
  });

  $effect(() => {
    for (const l of sa.launches) {
      if (l.n <= chat.played.saLaunch) continue;
      chat.played.saLaunch = l.n;
      launches.push({ kind: 'sa', toolId: l.toolId, taskId: null });
    }
    void drain();
  });

  $effect(() => {
    for (const ev of sa.events) {
      if (ev.n <= chat.played.saEvent) continue;
      chat.played.saEvent = ev.n;
      celebrations.push({ kind: 'sa', id: ev.id, status: ev.state });
    }
    void drain();
  });

  $effect(() => {
    for (const h of sa.handoffs) {
      if (h.n <= chat.played.saHand) continue;
      chat.played.saHand = h.n;
      handoffs.push({ kind: 'sa', id: h.id, key: h.key });
    }
    void drain();
  });
</script>

<div class="layer" bind:this={layer} aria-hidden="true"></div>

<style>
  .layer {
    position: fixed;
    inset: 0;
    z-index: var(--z-flight);
    pointer-events: none;
    overflow: hidden;
    contain: strict;
  }
  .layer :global(.ember) {
    position: absolute;
    left: 0;
    top: 0;
    width: 8px;
    height: 8px;
    border-radius: 2px;
    background: var(--heat);
    box-shadow: 0 0 10px 2px color-mix(in srgb, var(--heat) 70%, transparent);
    will-change: transform;
    backface-visibility: hidden;
  }
  .layer :global(.spark) {
    position: absolute;
    border-radius: 2px;
    background: var(--heat);
    animation: spark 0.42s ease-out forwards;
    will-change: transform, opacity;
  }
  @keyframes spark {
    to {
      opacity: 0;
      transform: scale(0.2);
    }
  }
</style>
