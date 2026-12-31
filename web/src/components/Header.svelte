<script lang="ts">
  import { trackPopover } from '../lib/popover.svelte';
  import { t } from '../lib/i18n.svelte';
  import { app } from '../lib/app.svelte';
  import { showcase } from '../lib/showcase.svelte';
  import type { Chat } from '../lib/chat.svelte';
  import { dismiss, autofocus } from '../lib/actions';
  import { S } from '../lib/strings';
  import { clock, runClock, tildePath } from '../lib/util';
  import Icon from './Icon.svelte';
  import { windowName } from '../lib/limits';

  let { chat }: { chat: Chat } = $props();

  let now = $state(Date.now());
  $effect(() => {
    if (chat.long?.at == null && !chat.resume) return;
    now = Date.now();
    const clock = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(clock);
  });

  // Suppress 'connecting' strip on fast local opens (< 300ms) or while Transcript already shows its centered initial spinner.
  let showConnecting = $state(false);
  $effect(() => {
    if (chat.link !== 'connecting' || !chat.loaded) { showConnecting = false; return; }
    const t = setTimeout(() => (showConnecting = true), 300);
    return () => clearTimeout(t);
  });

  let editing = $state(false);
  let draft = $state('');
  let menu = $state<'more' | null>(null);
  // the phone's back button closes an open popover first (App.svelte)
  $effect(() => {
    if (menu) return trackPopover(() => (menu = null));
  });

  const title = $derived(chat.title || S.untitled);

  function startRename() {
    draft = chat.state?.sessionName ?? chat.title;
    editing = true;
  }
  function commitRename() {
    editing = false;
    const name = draft.trim();
    if (name !== (chat.state?.sessionName ?? '')) void chat.rename(name);
  }
</script>

<header>
  <button class="icon-btn menu" type="button" aria-label={S.sessionList} onclick={() => (app.sidebarOpen = true)}>
    <Icon name="menu" />
  </button>

  <div class="id">
    {#if editing}
      <input class="field name" data-priv="titles" bind:value={draft} use:autofocus onblur={commitRename}
        onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing) commitRename(); if (e.key === 'Escape') editing = false; }} />
    {:else}
      <button class="title" type="button" onclick={startRename} title={S.rename} data-priv="titles">{title}</button>
    {/if}
    <span class="cwd mono" data-priv="paths">{tildePath(chat.runtime.cwd, app.home)}</span>
  </div>

  <div class="tools">
    <div class="pop" use:dismiss={() => { if (menu === 'more') menu = null; }}>
      <button class="icon-btn" type="button" aria-label={S.more} aria-haspopup="menu" aria-expanded={menu === 'more'} onclick={() => (menu = menu === 'more' ? null : 'more')}>
        <Icon name="more" />
      </button>
      {#if menu === 'more'}
        <div class="sheet narrow" role="menu">
          <button role="menuitem" type="button" onclick={() => ((menu = null), startRename())}>{S.rename}</button>
          <button role="menuitem" type="button" disabled={chat.running || chat.compacting} onclick={() => ((menu = null), chat.compact())}>{S.compact}</button>
          <button role="menuitem" type="button" disabled={chat.running} onclick={() => ((menu = null), chat.newSession())}>{S.newSession}</button>
          <hr />
          <button role="menuitem" type="button" disabled={!chat.sessionFile} onclick={() => ((menu = null), chat.sessionFile && (app.treeTarget = { path: chat.sessionFile, cwd: chat.runtime.cwd, title }))}>{t('header.tree')}</button>
          <button role="menuitem" type="button" onclick={() => ((menu = null), app.openInspector('files'))}>{t('header.changed')}</button>
          <hr />
          <button role="menuitem" type="button" onclick={() => ((menu = null), app.closeChat(chat))}>{S.closeSession}</button>
        </div>
      {/if}
    </div>

    <button class="icon-btn panel-btn" type="button" aria-label={S.inspector} aria-pressed={app.showInspector} onclick={() => app.toggleInspector()}>
      <Icon name="panel" />
      {#if chat.live.drafts.length && !(app.narrow ? app.inspectorDrawer : app.inspectorOpen)}<i class="busy" role="img" aria-label={t('live.busy')}></i>{/if}
    </button>
  </div>
</header>

{#if (chat.link !== 'open' && (chat.link !== 'connecting' || showConnecting)) || chat.compacting || chat.retry || chat.long || chat.resume}
  {@const long = chat.link === 'open' && !chat.compacting ? chat.long : null}
  {@const resume = chat.link === 'open' && !chat.compacting && !long ? chat.resume : null}
  <div class="strip" class:bad={chat.link === 'exited'} class:long={!!long || !!resume} role="status">
    {#if chat.link === 'exited'}
      {S.exited}
      <span class="acts">
        <button class="btn primary" type="button" onclick={() => app.reopenChat(chat)}><Icon name="refresh" size={14} />{S.reopen}</button>
        <button class="btn" type="button" onclick={() => app.closeChat(chat)}>{S.closeSession}</button>
      </span>
    {:else if chat.link === 'reconnecting'}{S.reconnecting}
    {:else if chat.link === 'connecting'}{S.connecting}
    {:else if chat.compacting}{S.compacting}
    {:else if long}
      <span class="msg" title={showcase.tip('hosts', long.error)}>
        <b>{t('long.name')}</b>
        {#if long.at != null}{t('long.nextPre')} <b class="clock">{runClock(long.at - now)}</b> {t('long.nextPost', { n: long.attempt, max: long.max })}
        {:else}{t('long.trying', { n: long.attempt, max: long.max })}{/if}
      </span>
      <span class="acts">
        {#if long.at != null}<button class="btn go" type="button" onclick={() => chat.longAct('now')}>{t('long.now')}</button>{/if}
        <button class="btn" type="button" onclick={() => chat.longAct('stop')}>{t('long.stop')}</button>
      </span>
    {:else if resume}
      {@const resumeTip = resume.known ? (resume.window ? t('resume.tipWindow', { window: windowName(resume.window), clock: clock(resume.at) }) : t('resume.tip', { clock: clock(resume.at) })) : t('resume.tipGuess')}
      {@const resumeTextTip = showcase.tip('chat', resume.text)}
      <span class="msg" title={resumeTextTip ? `${resumeTip}\n${resumeTextTip}` : resumeTip}>
        {t('resume.reached')} · {#if !resume.known}{t('resume.about')} {/if}<b class="clock">{runClock(resume.at - now)}</b> <span data-priv="chat">{t('resume.then', { text: showcase.text(resume.text) })}</span>
      </span>
      <span class="acts">
        <button class="btn go" type="button" onclick={() => chat.resumeAct('now')}>{t('resume.now')}</button>
        <button class="btn" type="button" onclick={() => chat.resumeAct('stop')}>{t('long.stop')}</button>
      </span>
    {:else}{S.retrying} {chat.retry}{/if}
  </div>
{/if}

<style>
  header {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 20px 10px 24px;
    border-bottom: 1px solid var(--rule);
    min-height: 62px;
  }
  .menu {
    display: none;
  }
  .id {
    flex: 1;
    min-width: 0;
    display: grid;
    line-height: 1.3;
  }
  .title {
    justify-self: start;
    max-width: 100%;
    font-weight: 680;
    font-size: 16px;
    letter-spacing: -0.01em;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    text-align: left;
    border-radius: 4px;
  }
  @media (hover: hover) {
    .title:hover {
      text-decoration: underline;
      text-decoration-color: var(--rule);
      text-underline-offset: 4px;
    }
  }

  .name {
    font-weight: 680;
    font-size: 16px;
    width: min(100%, 420px);
  }
  .cwd {
    color: var(--ink-3);
    font-size: 12px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .pop {
    position: relative;
  }
  .sheet {
    position: absolute;
    right: 0;
    top: calc(100% + 6px);
    width: 320px;
    max-height: min(420px, 70vh);
    overflow: auto;
    z-index: var(--z-sheet);
    padding: 6px;
    background: var(--raised);
    border: 1px solid var(--rule);
    border-radius: 10px;
    box-shadow: var(--shadow);
    display: grid;
    gap: 4px;
  }
  .sheet.narrow {
    width: 200px;
  }
  .sheet button {
    width: 100%;
    text-align: left;
    padding: 7px 10px;
    border-radius: 6px;
    display: flex;
    justify-content: space-between;
    gap: 12px;
    align-items: baseline;
  }
  .sheet button:disabled {
    color: var(--ink-3);
    cursor: not-allowed;
  }
  @media (hover: hover) {
    .sheet button:hover:not(:disabled) {
      background: var(--paper-sunk);
    }
  }

  hr {
    border: 0;
    border-top: 1px solid var(--rule);
    margin: 2px 0;
    width: 100%;
  }
  .strip {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 12px;
    padding: 6px 16px;
    font-size: 13.5px;
    background: var(--heat-wash);
    color: var(--ink);
  }
  .strip.bad {
    background: color-mix(in srgb, var(--bad) 18%, var(--paper));
    flex-wrap: wrap;
    row-gap: 6px;
  }
  /* unlike a retry under way, this one has stopped for an hour: it has to be seen from across the room */
  .strip.long {
    background: var(--accent);
    color: var(--accent-ink);
  }
  /* one line on a phone too: the words give way (cut with …, whole in the tooltip), the buttons never */
  .strip.long .msg {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .strip.long .acts {
    flex-shrink: 0;
  }
  .strip.long b {
    font-weight: inherit;
    margin-right: 6px;
  }
  /* the countdown: heavy, fixed-width digits, so it ticks without the line moving */
  .strip.long .clock {
    margin: 0;
    font-weight: 750;
    font-variant-numeric: tabular-nums;
    letter-spacing: -0.01em;
  }
  /* on the orange strip: the action in dark (the colors of a primary button, turned around), stop as a dark wash */
  .strip.long .btn {
    border-color: transparent;
    background: color-mix(in srgb, var(--accent-ink) 14%, transparent);
    color: var(--accent-ink);
    font-weight: 600;
  }
  .strip.long .btn.go {
    background: var(--accent-ink);
    color: var(--accent);
  }
  @media (hover: hover) {
    .strip.long .btn:hover {
      background: color-mix(in srgb, var(--accent-ink) 24%, transparent);
    }
    .strip.long .btn.go:hover {
      background: color-mix(in srgb, var(--accent-ink) 85%, transparent);
    }
  }
  .acts {
    display: inline-flex;
    gap: 6px;
  }
  .acts .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 30px;
    padding: 0 12px;
  }
  @media (max-width: 900px) {
    .menu {
      display: inline-grid;
    }
    header {
      padding: calc(10px + env(safe-area-inset-top)) calc(12px + env(safe-area-inset-right)) 10px calc(12px + env(safe-area-inset-left));
    }
  }
  .panel-btn {
    position: relative;
  }
  .busy {
    position: absolute;
    top: 6px;
    right: 5px;
    width: 8px;
    height: 8px;
    border-radius: 2px;
    background: var(--heat);
  }
</style>
