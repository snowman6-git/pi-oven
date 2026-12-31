<script lang="ts">
  import { t } from '../lib/i18n.svelte';
  import { S } from '../lib/strings';
  import { app } from '../lib/app.svelte';
  import { showcase } from '../lib/showcase.svelte';
  import Modal from './ui/Modal.svelte';

  const d = $derived(app.dialog);
  const MAX = 6;
</script>

{#if d}
  <!-- Escape or a click on the backdrop answers "no". Focus starts on Cancel so a stray Enter never deletes. -->
  <Modal
    width="440px"
    labelledby="cf-title"
    describedby={d.body ? 'cf-body' : undefined}
    oncancel={(e) => { e.preventDefault(); d.resolve(false); }}
  >
    <div class="box">
      <h2 id="cf-title">{d.title}</h2>
      {#if d.body}<p id="cf-body">{showcase.text(d.body)}</p>{/if}
      {#if d.items?.length}
        <ul>
          {#each d.items.slice(0, MAX) as it}<li data-priv="titles">{showcase.text(it)}</li>{/each}
          {#if d.items.length > MAX}<li class="more">{t('confirm.more', { n: d.items.length - MAX })}</li>{/if}
        </ul>
      {/if}
      <div class="foot">
        <!-- svelte-ignore a11y_autofocus -->
        <button class="btn" type="button" autofocus onclick={() => d.resolve(false)}>{S.cancel}</button>
        <button class="btn" class:danger={d.danger} class:primary={!d.danger} type="button" onclick={() => d.resolve(true)}>{d.confirm}</button>
      </div>
    </div>
  </Modal>
{/if}

<style>
  .box {
    padding: 22px;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 12px;
  }
  h2 {
    margin: 0;
    font-size: 18px;
    letter-spacing: -0.01em;
    overflow-wrap: anywhere;
  }
  p {
    margin: 0;
    color: var(--ink-2);
    font-size: 14px;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 8px 12px;
    border-radius: 8px;
    background: var(--code-bg);
    display: grid;
    gap: 4px;
    max-height: 32dvh;
    overflow: auto;
    font-size: 13.5px;
  }
  li {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .more {
    color: var(--ink-3);
  }
  .foot {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 4px;
  }
</style>
