<script lang="ts">
  import { t } from '../lib/i18n.svelte';
  import type { Chat } from '../lib/chat.svelte';
  import { showcase } from '../lib/showcase.svelte';
  import { S } from '../lib/strings';
  import { autofocus } from '../lib/actions';
  import Modal from './ui/Modal.svelte';

  let { chat }: { chat: Chat } = $props();

  const d = $derived(chat.dialogs[0]);
  let value = $state('');

  // Re-seed the field whenever a different request is shown.
  $effect(() => {
    if (!d) return;
    value = d.method === 'editor' ? (d.prefill ?? '') : '';
  });

  const cancel = () => d && chat.respond(d.id, { cancelled: true });
  /** The built-in permission extension asks "Allow <tool> to run?"; that one is said in the page's language. */
  const titleOf = (title: string) => {
    const m = /^Allow (\S+) to run\?$/.exec(title);
    return m ? t('ext.allow', { tool: m[1] }) : title;
  };
</script>

{#if d}
  {#key d.id}
    <Modal width="520px" fullscreenMobile labelledby="xd-title" oncancel={(e) => { e.preventDefault(); cancel(); }}>
      <div class="box">
        <h2 id="xd-title">{titleOf(d.title)}</h2>

        {#if d.method === 'confirm'}
          <p class="msg" data-priv="chat">{showcase.text(d.message)}</p>
          <div class="foot">
            <button class="btn" type="button" use:autofocus onclick={() => chat.respond(d.id, { confirmed: false })}>{S.cancel}</button>
            <button class="btn primary" type="button" onclick={() => chat.respond(d.id, { confirmed: true })}>{S.confirm}</button>
          </div>
        {:else if d.method === 'select'}
          <ul class="opts">
            {#each d.options as o, i}
              <li><button type="button" use:autofocus={i === 0} onclick={() => chat.respond(d.id, { value: o })}>{showcase.text(o)}</button></li>
            {/each}
          </ul>
          <div class="foot"><button class="btn quiet" type="button" onclick={cancel}>{S.cancel}</button></div>
        {:else}
          {#if d.method === 'input'}
            <input class="field" data-priv="chat" bind:value placeholder={d.placeholder ?? ''} use:autofocus
              onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing) chat.respond(d.id, { value }); }} />
          {:else}
            <textarea class="field mono" data-priv="chat" rows="12" bind:value use:autofocus></textarea>
          {/if}
          <div class="foot">
            <button class="btn quiet" type="button" onclick={cancel}>{S.cancel}</button>
            <button class="btn primary" type="button" onclick={() => chat.respond(d.id, { value })}>{S.submit}</button>
          </div>
        {/if}
      </div>
    </Modal>
  {/key}
{/if}

<style>
  .box {
    padding: 22px;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 14px;
  }
  h2 {
    margin: 0;
    font-size: 18px;
    letter-spacing: -0.01em;
    overflow-wrap: anywhere;
  }
  .msg {
    margin: 0;
    padding: 10px 12px;
    border-radius: 8px;
    background: var(--code-bg);
    color: var(--ink-2);
    font: 13px/1.55 var(--font-mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 40dvh;
    overflow: auto;
  }
  .opts {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 4px;
    max-height: 50vh;
    overflow: auto;
  }
  .opts button {
    width: 100%;
    overflow-wrap: anywhere;
    text-align: left;
    padding: 9px 12px;
    border-radius: 8px;
    border: 1px solid var(--rule);
  }
  @media (hover: hover) {
    .opts button:hover {
      border-color: var(--accent);
      background: var(--accent-wash);
    }
  }

  textarea.field {
    height: auto;
    padding: 10px;
    resize: vertical;
  }
  .foot {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  @media (max-width: 720px) {
    .box {
      display: flex;
      flex-direction: column;
      height: 100dvh;
      padding: calc(18px + env(safe-area-inset-top)) 16px calc(16px + env(safe-area-inset-bottom));
    }
    .msg,
    .opts,
    textarea.field {
      flex: 1;
      max-height: none;
      min-height: 0;
    }
    .foot {
      margin-top: auto;
    }
  }
</style>
