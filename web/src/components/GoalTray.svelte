<script lang="ts">
  // Autonomous goal bar above the message box (@narumitw/pi-goal). Shown only when `pi-goal` is installed and a goal
  // is active, waiting, paused, blocked, or just completed.
  import { t as tr } from '../lib/i18n.svelte';
  import type { Chat } from '../lib/chat.svelte';
  import { showcase } from '../lib/showcase.svelte';
  import { compactNumber, duration, runClock } from '../lib/util';
  import Icon from './Icon.svelte';

  let { chat }: { chat: Chat } = $props();

  let open = $state(false);
  let dismissedId = $state<string | null>(null);
  let now = $state(Date.now());

  const goal = $derived(chat.goal);
  const raw = $derived(chat.goalStatus);
  const show = $derived(chat.hasGoal && (!!goal || !!raw) && !(goal?.status === 'complete' && dismissedId === goal.id));

  const waitingAt = $derived(goal?.waiting?.resumeAt ?? null);
  const needsClock = $derived(!!waitingAt && waitingAt > now);
  $effect(() => {
    if (!waitingAt) return;
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(timer);
  });

  const tone = $derived.by(() => {
    if (!goal) return raw === 'complete' ? 'ok' : 'run';
    if (goal.status === 'complete') return 'ok';
    if (goal.status === 'blocked') return 'bad';
    if (goal.waiting || goal.status === 'usage_limited' || goal.status === 'budget_limited') return 'wait';
    if (goal.status === 'paused') return 'paused';
    return 'run';
  });

  const statusLabel = $derived.by(() => {
    if (!goal) return raw === 'complete' ? tr('goal.status.complete') : tr('goal.status.active');
    if (goal.waiting) return tr('goal.status.waiting');
    return tr(`goal.status.${goal.status}`);
  });

  const headline = $derived(
    goal?.text ? showcase.text(goal.text.split('\n')[0]) : raw ? showcase.text(raw) : tr('goal.title'),
  );

  const budgetPct = $derived(
    goal?.tokenBudget ? Math.min(100, Math.round((goal.tokensUsed / goal.tokenBudget) * 100)) : null,
  );

  const canPause = $derived(goal?.status === 'active');
  const canResume = $derived(
    !!goal && (goal.status === 'paused' || goal.status === 'blocked' || goal.status === 'usage_limited' || goal.status === 'budget_limited'),
  );

  function closeOrClear() {
    if (goal?.status === 'complete') {
      dismissedId = goal.id;
      open = false;
    } else {
      chat.goalCmd('clear');
    }
  }
</script>

{#if show}
  <div class="goal" class:open role="region" aria-label={tr('goal.title')}>
    <div class="head">
      <button class="bar" type="button" aria-expanded={open} aria-controls="goal-body" onclick={() => (open = !open)}>
        <i class="sq {tone}" aria-hidden="true"></i>
        <span class="st {tone}">{statusLabel}</span>
        <span class="hl" data-priv="chat">{headline}</span>
        {#if needsClock && waitingAt}
          <span class="num mono">{runClock(waitingAt - now)}</span>
        {:else if goal}
          <span class="num mono">
            {#if goal.iteration > 0}{tr('goal.iterShort', { n: goal.iteration })}{/if}{#if goal.tokenBudget}{goal.iteration > 0 ? ' · ' : ''}{compactNumber(goal.tokensUsed)}/{compactNumber(goal.tokenBudget)}{/if}
          </span>
        {/if}
        <span class="chev" class:down={open}><Icon name="up" size={14} /></span>
      </button>
      <div class="acts">
        {#if canPause}
          <button class="act" type="button" title={tr('goal.pause')} onclick={() => chat.goalCmd('pause')}>{tr('goal.pause')}</button>
        {:else if canResume}
          <button class="act primary" type="button" title={tr('goal.resume')} onclick={() => chat.goalCmd('resume')}>{tr('goal.resume')}</button>
        {/if}
        <button class="x" type="button" aria-label={goal?.status === 'complete' ? tr('goal.hide') : tr('goal.clear')} title={goal?.status === 'complete' ? tr('goal.hide') : tr('goal.clear')} onclick={closeOrClear}>
          <Icon name="x" size={14} />
        </button>
      </div>
    </div>

    {#if open && goal}
      <div id="goal-body" class="body">
        {#if goal.text}
          <p class="obj" data-priv="chat">{showcase.text(goal.text)}</p>
        {/if}
        {#if goal.tokenBudget && budgetPct != null}
          <div class="brow">
            <div class="meter" role="meter" aria-valuenow={budgetPct} aria-valuemin="0" aria-valuemax="100" aria-label={tr('goal.budget')}>
              <i class:warm={budgetPct > 75} style="transform:scaleX({budgetPct / 100})"></i>
            </div>
            <span class="mono">{compactNumber(goal.tokensUsed)} / {compactNumber(goal.tokenBudget)} ({budgetPct}%)</span>
          </div>
        {/if}
        <div class="meta">
          <span>{tr('goal.iter', { n: goal.iteration })}</span>
          {#if goal.automaticModelTurns > 0}<span>· {tr('goal.turns', { n: goal.automaticModelTurns })}</span>{/if}
          {#if goal.timeUsedSeconds > 0}<span>· {duration(goal.timeUsedSeconds * 1000)}</span>{/if}
          {#if !goal.tokenBudget && goal.tokensUsed > 0}<span>· {compactNumber(goal.tokensUsed)} tok</span>{/if}
        </div>
        {#if goal.waiting}
          <p class="note wait" data-priv="chat">
            {showcase.text(goal.waiting.reason)}{#if needsClock && waitingAt} · <b class="mono">{runClock(waitingAt - now)}</b>{/if}
          </p>
        {/if}
        {#if goal.safetyPauseCause}
          <p class="note warn">{tr(`goal.safety.${goal.safetyPauseCause}`)}</p>
        {/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  .goal {
    max-width: calc(var(--measure) + 74px);
    margin: 0 auto 8px;
    border: 1px solid var(--rule);
    border-radius: 10px;
    background: var(--raised);
    overflow: hidden;
  }
  .goal.open {
    border-radius: 12px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .goal.open .head {
    border-bottom: 1px solid var(--rule);
  }
  .bar {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 9px;
    height: 38px;
    padding: 0 4px 0 14px;
    text-align: left;
    font-size: 13px;
  }
  .sq {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 2px;
    background: var(--rule);
  }
  .sq.run { background: var(--heat); }
  .sq.wait { background: var(--accent); }
  .sq.ok { background: var(--ok); }
  .sq.bad { background: var(--bad); }
  .sq.paused { background: var(--ink-3); }
  .st {
    flex: none;
    font-size: 12px;
    font-weight: 650;
    color: var(--ink-2);
    white-space: nowrap;
  }
  .st.run { color: var(--heat); }
  .st.wait { color: var(--accent); }
  .st.ok { color: var(--ok); }
  .st.bad { color: var(--bad); }
  .st.paused { color: var(--ink-3); }
  .hl {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--ink);
    font-weight: 540;
  }
  .num {
    flex: none;
    font-size: 12px;
    color: var(--ink-3);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .chev {
    flex: none;
    color: var(--ink-3);
    display: inline-grid;
    transition: rotate 0.14s;
  }
  .chev.down {
    rotate: 180deg;
  }
  .acts {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding-right: 6px;
  }
  .act {
    height: 24px;
    padding: 0 9px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 600;
    color: var(--ink-2);
    background: var(--paper-sunk);
    white-space: nowrap;
  }
  .act.primary {
    background: var(--accent);
    color: var(--accent-ink);
  }
  @media (hover: hover) {
    .act:not(.primary):hover {
      background: var(--rule);
      color: var(--ink);
    }
  }
  .x {
    flex: none;
    width: 28px;
    height: 28px;
    border-radius: 7px;
    display: inline-grid;
    place-items: center;
    color: var(--ink-3);
  }
  @media (hover: hover) {
    .x:hover {
      background: var(--rule);
      color: var(--ink);
    }
  }
  .body {
    padding: 10px 14px 12px;
    display: grid;
    gap: 8px;
    max-height: min(300px, 38dvh);
    overflow: auto;
    overscroll-behavior: contain;
  }
  .obj {
    margin: 0;
    font-size: 13.5px;
    line-height: 1.5;
    color: var(--ink);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 8em;
    overflow: auto;
    overscroll-behavior: contain;
  }
  .brow {
    display: flex;
    align-items: center;
    gap: 10px;
    font-size: 12px;
    color: var(--ink-3);
  }
  .meter {
    flex: 1;
    height: 6px;
    border-radius: 3px;
    background: var(--rule);
    overflow: hidden;
  }
  .meter i {
    display: block;
    height: 100%;
    background: var(--accent);
    transform-origin: left;
  }
  .meter i.warm {
    background: var(--heat);
  }
  .meta {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    font-size: 12px;
    color: var(--ink-3);
    font-variant-numeric: tabular-nums;
  }
  .note {
    margin: 0;
    padding: 7px 10px;
    border-radius: 6px;
    font-size: 12.5px;
    line-height: 1.45;
  }
  .note.wait {
    background: var(--accent-wash);
    color: var(--ink);
  }
  .note.warn {
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent);
    color: var(--accent);
  }
</style>
