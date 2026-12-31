<script module lang="ts">
  import type { Chat } from '../../lib/chat.svelte';
  import type { SessionSummary } from '../../lib/protocol';

  export type SidebarEntry = {
    key: string;
    cwd: string;
    title: string;
    when: number;
    turns: number;
    session?: SessionSummary;
    chat?: Chat;
  };
</script>

<script lang="ts">
  import { app } from '../../lib/app.svelte';
  import { contextMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { t } from '../../lib/i18n.svelte';
  import { showcase } from '../../lib/showcase.svelte';
  import { S } from '../../lib/strings';
  import { baseName, relativeTime, runClock, tildePath } from '../../lib/util';
  import Icon from '../Icon.svelte';

  let {
    entry,
    open2,
    pinned,
    now,
    renaming,
    initialDraft = '',
    rowItems,
    onopen,
    onremove,
    oncommit,
    oncancelRename,
  }: {
    entry: SidebarEntry;
    open2: boolean;
    pinned: boolean;
    now: number;
    renaming: boolean;
    initialDraft?: string;
    rowItems: () => MenuItem[];
    onopen: () => void;
    onremove: () => void;
    oncommit: (draft: string) => void;
    oncancelRename: () => void;
  } = $props();

  let draft = $state('');
  $effect.pre(() => {
    if (renaming) draft = initialDraft;
  });

  const focusSelect = (node: HTMLInputElement) => {
    node.focus();
    node.select();
  };

  /** What an open session is doing, for the second line of its row. */
  const doing = (c: Chat) =>
    c.running ? t('sidebar.stRunning') : c.bg.running > 0 ? t('sidebar.stBg', { n: c.bg.running }) : c.unseen ? t('sidebar.stUnseen') : t('sidebar.stIdle');

  const checked = $derived(!!entry.session && app.picked.includes(entry.session.path));
  const locked = $derived(app.selecting && (!entry.session || !app.canDelete(entry.session)));
  const cur = $derived(!app.selecting && !!entry.chat && entry.chat.runtime.id === app.currentId);
</script>

<li class:active={cur} class:checked class:two={open2} class:closed={open2 && !entry.chat}>
  {#if renaming}
    <div class="row editing">
      <span class="state" class:open={!!entry.chat} aria-hidden="true"></span>
      <input
        class="rename"
        data-priv="titles"
        aria-label={t('sidebar.sessionName')}
        placeholder={t('sidebar.sessionName')}
        bind:value={draft}
        use:focusSelect
        onkeydown={(ev) => {
          if (ev.isComposing) return;
          if (ev.key === 'Enter') {
            ev.preventDefault();
            oncommit(draft);
          } else if (ev.key === 'Escape') {
            ev.preventDefault();
            oncancelRename();
          }
        }}
        onblur={() => oncommit(draft)}
      />
    </div>
  {:else}
    <button
      class="row"
      class:selecting={app.selecting}
      class:locked
      type="button"
      onclick={onopen}
      use:contextMenu={rowItems}
      role={app.selecting ? 'checkbox' : undefined}
      aria-checked={app.selecting ? checked : undefined}
      aria-disabled={locked || undefined}
      title={locked ? t('sidebar.lockedHint') : open2 ? undefined : showcase.tip('paths', `${tildePath(entry.cwd, app.home)} · ${relativeTime(entry.when)}`)}
      aria-current={cur ? 'true' : undefined}
    >
      {#if app.selecting}
        <span class="box" class:on={checked} aria-hidden="true">{#if checked}<Icon name="check" size={12} />{/if}</span>
      {:else}
        <span
          class="state"
          class:run={entry.chat?.running}
          class:open={!!entry.chat}
          class:unseen={entry.chat?.unseen}
          class:bg={!entry.chat?.running && (entry.chat?.bg.running ?? 0) > 0}
          role="img"
          aria-label={entry.chat?.running ? S.running : entry.chat ? t('sidebar.opened') : ''}
        ></span>
      {/if}
      {#if open2}
        <span class="lines">
          <span class="t" data-priv="titles">{entry.title}</span>
          <span class="sub"><span data-priv="paths">{baseName(entry.cwd)}</span>{` · ${entry.chat ? doing(entry.chat) : t('sidebar.stClosed')}`}</span>
        </span>
        {#if entry.chat?.running && entry.chat.runSince != null}
          <span class="m clock">{runClock(Math.max(0, now - entry.chat.runSince))}</span>
        {:else}
          <span class="m">{#if pinned}<span class="pin" role="img" aria-label={t('sidebar.pinned')} title={t('sidebar.pinned')}><Icon name="pin" size={12} /></span>{/if}{relativeTime(entry.when)}</span>
        {/if}
      {:else}
        <span class="t" data-priv="titles">{entry.title}</span>
        <span class="tag mono" data-priv="paths">{baseName(entry.cwd)}</span>
      {/if}
    </button>
  {/if}
  {#if (entry.session || entry.chat) && !app.selecting && !renaming}
    <button class="del icon-btn sm" type="button" aria-label={S.deleteSession} title={S.deleteSession} onclick={onremove}>
      <Icon name="trash" size={15} />
    </button>
  {/if}
</li>

<style>
  li {
    position: relative;
    border-radius: 8px;
  }
  li.active {
    background: var(--raised);
  }
  li.checked {
    background: var(--accent-wash);
  }
  li:not(.two) .t {
    color: var(--ink-2);
  }
  li.two .row {
    align-items: start;
  }
  li.two .state {
    margin-top: 6px;
  }
  /* closed: an empty square where an open one has its colour */
  li:not(.two) .row .state,
  li.closed .row .state {
    box-shadow: inset 0 0 0 1px var(--ink-3);
    opacity: 0.6;
  }
  .row {
    -webkit-touch-callout: none;
    user-select: none;
    width: 100%;
    display: grid;
    grid-template-columns: 8px minmax(0, 1fr) auto;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    text-align: left;
    border-radius: 8px;
  }
  .row.editing {
    cursor: text;
  }
  .row.editing .state {
    justify-self: start;
  }
  .row.selecting {
    grid-template-columns: 18px minmax(0, 1fr) auto;
  }
  .row.locked {
    opacity: 0.45;
    cursor: not-allowed;
  }
  @media (hover: hover) {
    li:not(.active) .row:hover {
      background: color-mix(in srgb, var(--rule) 45%, transparent);
    }
  }
  .rename {
    min-width: 0;
    height: 26px;
    padding: 0 8px;
    border-radius: 6px;
    border: 1px solid var(--accent);
    background: var(--raised);
    color: var(--ink);
    font: inherit;
    font-size: 14px;
  }
  .rename:focus {
    outline: none;
  }
  .lines {
    display: grid;
    min-width: 0;
    line-height: 1.3;
  }
  .sub {
    font-size: 12px;
    color: var(--ink-3);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tag {
    font-size: 11px;
    color: var(--ink-3);
    max-width: 88px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .t {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 14px;
  }
  .m {
    font-size: 12px;
    color: var(--ink-3);
    font-variant-numeric: tabular-nums;
  }
  .m .pin {
    display: inline-flex;
    vertical-align: -1px;
    margin-right: 4px;
  }
  .m.clock {
    color: var(--heat);
    font-family: var(--font-mono);
    font-size: 11px;
  }
  .state {
    width: 8px;
    height: 8px;
    border-radius: 2px;
  }
  .state.open {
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
  .box {
    flex: none;
    width: 18px;
    height: 18px;
    border-radius: 5px;
    border: 1.5px solid var(--ink-3);
    display: grid;
    place-items: center;
    color: var(--accent-ink);
    background: transparent;
  }
  .box.on {
    background: var(--accent);
    border-color: var(--accent);
  }
  .sm {
    width: 28px;
    height: 28px;
  }
  .del {
    position: absolute;
    right: 2px;
    top: 50%;
    translate: 0 -50%;
    display: none;
    background: var(--paper-sunk);
  }
  .del:focus-visible {
    display: inline-grid;
  }
  @media (hover: hover) {
    li:hover .del {
      display: inline-grid;
    }
    li:hover:has(.del) .m,
    li:hover:has(.del) .tag {
      visibility: hidden;
    }
  }
</style>
