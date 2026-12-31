<script lang="ts">
  // Messages waiting for the agent: a card of their own above the trays, so the trays stay against the message box
  // and do not move when the queue comes and goes.
  import type { Chat } from '../lib/chat.svelte';
  import { showcase } from '../lib/showcase.svelte';
  import { S } from '../lib/strings';
  import Icon from './Icon.svelte';

  let { chat }: { chat: Chat } = $props();
  const queued = $derived(chat.queue.steering.length + chat.queue.followUp.length);
</script>

{#if queued}
  <section class="queue" aria-label={S.queue}>
    <span class="qhead"><Icon name="clock" size={13} />{S.queue} {queued}</span>
    <ul>
      {#each chat.queue.steering as q}<li><b>{S.steer}</b><span class="q" data-priv="chat">{showcase.text(q)}</span></li>{/each}
      {#each chat.queue.followUp as q}<li><b>{S.followUp}</b><span class="q" data-priv="chat">{showcase.text(q)}</span></li>{/each}
    </ul>
    {#if chat.running}
      <button class="now" type="button" title={S.sendNowHint} onclick={() => void chat.sendNow('')}><Icon name="now" size={14} />{S.sendNow}</button>
    {/if}
  </section>
{/if}

<style>
  .queue {
    max-width: calc(var(--measure) + 74px);
    margin: 0 auto 8px;
    padding: 8px 8px 8px 14px;
    border: 1px solid var(--rule);
    border-radius: 10px;
    background: var(--raised);
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    grid-template-areas: 'head now' 'list list';
    align-items: center;
    row-gap: 4px;
    font-size: 13px;
  }
  .qhead {
    grid-area: head;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--ink-3);
    font-size: 12px;
    font-weight: 600;
  }
  .queue ul {
    grid-area: list;
    list-style: none;
    margin: 0;
    padding: 0 6px 0 0;
    display: grid;
    gap: 2px;
    /* four whole lines, then it scrolls (never a line cut in half) */
    max-height: calc(4 * 20px + 3 * 2px);
    overflow-y: auto;
    overscroll-behavior: contain;
  }
  .queue li {
    display: flex;
    gap: 8px;
    line-height: 20px;
    min-width: 0;
    color: var(--ink);
  }
  .queue b {
    flex: none;
    color: var(--ink-3);
    font-weight: 560;
  }
  .queue .q {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .queue .now {
    grid-area: now;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 26px;
    padding: 0 10px;
    border-radius: 7px;
    font-size: 12.5px;
    font-weight: 600;
    color: var(--accent);
  }
  @media (hover: hover) {
    .queue .now:hover {
      background: var(--accent-wash);
    }
  }
</style>
