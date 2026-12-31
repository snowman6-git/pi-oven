<script lang="ts">
  // Completion notices in the conversation for background tasks and background subagent runs.
  import { noticeName } from '../addons/subagents';
  import type { Chat, Item } from '../lib/chat.svelte';
  import { flightAnchor } from '../lib/flight.svelte';
  import { t } from '../lib/i18n.svelte';
  import { showcase } from '../lib/showcase.svelte';
  import { duration } from '../lib/util';
  import Markdown from './Markdown.svelte';

  let { item, chat }: { item: Extract<Item, { kind: 'task' | 'subagent' }>; chat: Chat } = $props();

  /** A subagent notice opened to its full result. */
  let saOpen = $state(false);

  /** "완료 · 3.2s", "실패 (종료 코드 2) · 1.0s" */
  function taskLine(task: Extract<Item, { kind: 'task' }>) {
    const word = t(task.status === 'completed' ? 'turn.task.completed' : task.status === 'killed' ? 'turn.task.killed' : 'turn.task.failed');
    const code = task.exitCode != null && task.exitCode !== 0 ? t('turn.task.exitCode', { n: task.exitCode }) : '';
    return [word + code, task.durationMs != null ? duration(task.durationMs) : ''].filter(Boolean).join(' · ');
  }
</script>

{#if item.kind === 'task'}
  <div
    class="tnotice"
    class:hold={chat.bgHandoffHold.includes(item.id)}
    class:bad={item.status !== 'completed'}
    data-task-notice={item.id}
    use:flightAnchor={{ flight: chat.flight, kind: 'task-notice', id: item.id }}
  >
    <span class="tdot" aria-hidden="true"></span>
    <span class="tnm" data-priv="titles">{showcase.text(item.name)}</span>
    <span class="tres">{taskLine(item)}</span>
    <button class="tout" type="button" onclick={() => { chat.bgFocus = item.id; chat.bgOpen = true; }}>{t('turn.viewOutput')}</button>
  </div>
{:else}
  {@const n = item.notice}
  <div
    class="sanotice"
    class:hold={chat.sa.hold.includes(item.key)}
    class:bad={n.status !== 'completed'}
    data-sa-notice={item.key}
    use:flightAnchor={{ flight: chat.flight, kind: 'sa-notice', id: item.key }}
  >
    <div class="sahead">
      <span class="tdot" aria-hidden="true"></span>
      <b class="sanm">{noticeName(n)}</b>
      <span class="tres">{t(`sa.notice.${n.status}`)}{n.durationMs != null ? ' · ' + duration(n.durationMs) : ''}</span>
      {#if n.text}
        <button class="tout" type="button" aria-expanded={saOpen} onclick={() => (saOpen = !saOpen)}>
          {saOpen ? t('sa.notice.less') : t('sa.notice.more')}
        </button>
      {/if}
    </div>
    {#if n.text}
      {#if saOpen}<div class="sabody md" data-priv="chat"><Markdown source={showcase.text(n.text)} /></div>
      {:else}<p class="saprev" data-priv="chat">{showcase.text(n.text)}</p>{/if}
    {/if}
  </div>
{/if}

<style>
  /* a background task ended: pi's notice, as a bubble */
  .tnotice {
    display: inline-flex;
    align-items: center;
    gap: 9px;
    max-width: 100%;
    padding: 6px 8px 6px 12px;
    border: 1px solid var(--rule);
    border-radius: 999px;
    background: var(--raised);
    font-size: 13.5px;
  }
  .tnotice.hold,
  .sanotice.hold {
    visibility: hidden;
  }
  /* a background subagent run came back: a small card (its chip flew here), the result's first lines, the rest on request */
  .sanotice {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--rule);
    border-radius: 10px;
    background: var(--raised);
  }
  .sanotice.bad,
  .tnotice.bad {
    border-color: color-mix(in srgb, var(--bad) 45%, var(--rule));
  }
  .sanotice.bad .tdot,
  .tnotice.bad .tdot {
    background: var(--bad);
  }
  .sahead {
    display: flex;
    align-items: center;
    gap: 9px;
    min-width: 0;
  }
  .sanm {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 620;
  }
  .sahead .tout {
    margin-left: auto;
  }
  .saprev {
    margin: 0;
    color: var(--ink-2);
    font-size: 14px;
    line-height: 1.5;
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
    white-space: pre-line;
    overflow-wrap: anywhere;
  }
  .sabody {
    min-width: 0;
    font-size: 14px;
    max-height: min(420px, 55dvh);
    overflow: auto;
    overscroll-behavior: contain;
  }
  .tdot {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 2px;
    background: var(--ok);
  }
  .tnm {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 620;
  }
  .tres {
    flex: none;
    color: var(--ink-2);
    white-space: nowrap;
  }
  .tout {
    flex: none;
    height: 24px;
    padding: 0 10px;
    border-radius: 999px;
    background: var(--paper-sunk);
    color: var(--ink-2);
    font-size: 12.5px;
  }
  @media (hover: hover) {
    .tout:hover {
      background: var(--rule);
      color: var(--ink);
    }
  }
</style>
