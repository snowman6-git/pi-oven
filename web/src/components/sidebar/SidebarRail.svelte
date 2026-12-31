<script lang="ts">
  import { app } from '../../lib/app.svelte';
  import { t } from '../../lib/i18n.svelte';
  import { showcase } from '../../lib/showcase.svelte';
  import { S } from '../../lib/strings';
  import { baseName } from '../../lib/util';
  import Icon from '../Icon.svelte';

  let {
    offerShown,
    updSummary,
    onsearch,
  }: {
    offerShown: boolean;
    updSummary: string;
    onsearch: () => void;
  } = $props();

  const upd = $derived(app.updates);
</script>

<div class="strip">
  <img class="mark" src="/logo.svg" alt="pi-oven" width="28" height="28" />
  <button class="icon-btn" type="button" aria-label={t('sidebar.unfold')} title={t('sidebar.unfold')} onclick={() => app.toggleSidebarFold()}><Icon name="sidebar" size={20} /></button>
  <button class="icon-btn open" type="button" aria-label={S.openFolder} title={S.openFolder} onclick={() => (app.folderPicker = true)}><Icon name="folder" size={20} /></button>
  <button class="icon-btn" type="button" aria-label={S.searchSessions} title={S.searchSessions} onclick={onsearch}><Icon name="search" size={20} /></button>
  <div class="chats" role="group" aria-label={t('sidebar.openChats')}>
    {#each app.chats as c (c.runtime.id)}
      {@const ttl = c.state?.sessionName || c.title || baseName(c.runtime.cwd)}
      {@const tipTtl = showcase.tip('titles', ttl)}
      {@const tipPath = showcase.tip('paths', baseName(c.runtime.cwd))}
      <button class="chat" class:cur={c.runtime.id === app.currentId} type="button" title={tipTtl && tipPath ? `${tipTtl} (${tipPath})` : (tipTtl ?? tipPath)} aria-label={showcase.active('titles') ? t('sidebar.session') : ttl}
        aria-current={c.runtime.id === app.currentId ? 'true' : undefined} onclick={() => app.select(c.runtime.id)}>
        <span class="ch" data-priv="paths" aria-hidden="true">{Array.from(baseName(c.runtime.cwd))[0]?.toUpperCase() ?? '?'}</span>
        <span class="state" class:run={c.running} class:unseen={c.unseen} class:bg={!c.running && c.bg.running > 0} aria-hidden="true"></span>
      </button>
    {/each}
  </div>
  {#if offerShown || upd.running || app.ovenNotice}
    <button class="icon-btn upd-rail" class:busy={upd.running || app.ovenPhase === 'applying' || app.ovenPhase === 'restarting'} type="button" aria-label={S.updateAvailable} title={updSummary ? `${S.updateAvailable}: ${updSummary}` : S.updateAvailable}
      onclick={() => app.toggleSidebarFold()}><Icon name="update" size={20} /></button>
  {/if}
  <button class="icon-btn" class:showing={showcase.on} type="button" aria-label={t('sidebar.settings')} title={showcase.on ? t('sidebar.settingsShowcase') : t('sidebar.settings')} onclick={() => app.openSettings(showcase.on ? 'showcase' : undefined)}><Icon name={showcase.on ? 'eyeOff' : 'gear'} size={20} /></button>
</div>

<style>
  .strip {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 16px 0 12px;
    min-height: 0;
  }
  .mark {
    display: block;
    margin-bottom: 8px;
  }
  .strip .icon-btn {
    width: 40px;
    height: 40px;
  }
  .strip .open {
    color: var(--accent);
  }
  .chats {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    width: 100%;
    padding: 10px 0;
    margin-top: 6px;
    border-top: 1px solid var(--rule);
  }
  .chat {
    position: relative;
    width: 36px;
    height: 36px;
    flex: none;
    border-radius: 10px;
    background: var(--raised);
    border: 1px solid var(--rule);
    display: grid;
    place-items: center;
    font-weight: 700;
    font-size: 14px;
    color: var(--ink-2);
  }
  .chat.cur {
    border-color: var(--accent);
    color: var(--ink);
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .state {
    width: 8px;
    height: 8px;
    border-radius: 2px;
    background: var(--ink-3);
  }
  .state.bg {
    background: transparent;
    box-shadow: inset 0 0 0 1.5px var(--heat);
  }
  .state.unseen {
    background: var(--accent);
  }
  .state.run {
    background: var(--heat);
  }
  .chat .state {
    position: absolute;
    right: -3px;
    top: -3px;
    outline: 2px solid var(--paper-sunk);
  }
  .upd-rail {
    color: var(--accent);
  }
  .upd-rail.busy {
    color: var(--heat);
  }
  .showing {
    color: var(--accent);
  }
</style>
