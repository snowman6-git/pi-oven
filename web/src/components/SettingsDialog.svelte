<script lang="ts">
  import { api } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { t } from '../lib/i18n.svelte';
  import type { IconName } from '../lib/icons';
  import { settings } from '../lib/settings.svelte';
  import { S } from '../lib/strings';
  import About from './About.svelte';
  import AccountsSection from './AccountsSection.svelte';
  import Icon from './Icon.svelte';
  import ModelLevels from './ModelLevels.svelte';
  import ModelManager from './ModelManager.svelte';
  import SettingsAgentsTab from './settings/SettingsAgentsTab.svelte';
  import SettingsAutoTab from './settings/SettingsAutoTab.svelte';
  import SettingsChatTab from './settings/SettingsChatTab.svelte';
  import SettingsServerTab from './settings/SettingsServerTab.svelte';
  import SettingsShowcaseTab from './settings/SettingsShowcaseTab.svelte';
  import SettingsThemeTab from './settings/SettingsThemeTab.svelte';
  import Modal from './ui/Modal.svelte';

  let dlg = $state<HTMLDialogElement>();
  let panel = $state<HTMLElement>();

  // Split into two scopes: this browser (local UI) and the server (shared across devices).
  type Tab = 'theme' | 'chat' | 'showcase' | 'accounts' | 'auto' | 'agents' | 'models' | 'server' | 'about';
  const GROUPS: { id: 'local' | 'server'; tabs: { id: Tab; icon: IconName }[] }[] = [
    {
      id: 'local',
      tabs: [
        { id: 'theme', icon: 'light' },
        { id: 'chat', icon: 'chat' },
        { id: 'showcase', icon: 'eye' },
      ],
    },
    {
      id: 'server',
      tabs: [
        { id: 'accounts', icon: 'shield' },
        { id: 'auto', icon: 'clock' },
        { id: 'agents', icon: 'file' },
        { id: 'models', icon: 'code' },
        { id: 'server', icon: 'link' },
        { id: 'about', icon: 'info' },
      ],
    },
  ];
  const TABS = GROUPS.flatMap((g) => g.tabs);
  const TAB_ALIAS: Record<string, Tab> = { view: 'theme', composer: 'chat', pins: 'chat' };
  const resolveTab = (v: string | null | undefined): Tab | null => {
    if (!v) return null;
    if (TABS.some((x) => x.id === v)) return v as Tab;
    return TAB_ALIAS[v] ?? null;
  };
  const TAB_KEY = 'pi-oven.settings-tab';
  const askedRaw = app.settingsTab;
  app.settingsTab = null;
  let tab = $state<Tab>(((): Tab => {
    const asked = resolveTab(askedRaw);
    if (asked) return asked;
    try { return resolveTab(localStorage.getItem(TAB_KEY)) ?? 'theme'; } catch { return 'theme'; }
  })());
  if (askedRaw === 'pins') {
    const behavior = matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth';
    queueMicrotask(() => document.getElementById('st-pins')?.scrollIntoView({ behavior, block: 'start' }));
  }

  let pollOn = $state<boolean | null>(null);
  let agentsDirty = $state(false);
  let confirmingLeave = false;
  $effect(() => { void app.rev.settings; if (tab !== 'accounts') return; api.limitsPoll().then((p) => (pollOn = p.enabled)).catch(() => {}); });
  async function setPoll(on: boolean) {
    try { pollOn = (await api.setLimitsPoll(on)).enabled; } catch (e) { app.flash((e as Error).message); }
  }

  async function confirmLeaveAgents(kind: 'tab' | 'close'): Promise<boolean> {
    if (tab !== 'agents' || !agentsDirty) return true;
    if (confirmingLeave) return false;
    confirmingLeave = true;
    try {
      const ok = await app.ask({
        title: t('settings.agents.unsavedTitle'),
        body: t(kind === 'tab' ? 'settings.agents.unsavedLeaveBody' : 'settings.agents.unsavedCloseBody'),
        confirm: t(kind === 'tab' ? 'settings.agents.discardLeave' : 'settings.agents.discardClose'),
        danger: true,
      });
      if (ok) agentsDirty = false;
      return ok;
    } finally {
      confirmingLeave = false;
    }
  }

  async function pick(id: Tab): Promise<boolean> {
    if (id === tab) return true;
    if (!(await confirmLeaveAgents('tab'))) return false;
    tab = id;
    try { localStorage.setItem(TAB_KEY, id); } catch { /* private mode */ }
    panel?.scrollTo({ top: 0 });
    return true;
  }
  async function requestClose() {
    if (!(await confirmLeaveAgents('close'))) return;
    dlg?.close();
  }
  function onModalCancel(e: Event) {
    if (tab === 'agents' && (agentsDirty || confirmingLeave)) {
      e.preventDefault();
      void requestClose();
    }
  }
  async function onTabKey(e: KeyboardEvent) {
    const i = TABS.findIndex((x) => x.id === tab);
    const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
    const next = step ? (i + step + TABS.length) % TABS.length : e.key === 'Home' ? 0 : e.key === 'End' ? TABS.length - 1 : -1;
    if (next < 0) return;
    e.preventDefault();
    const target = TABS[next].id;
    if (await pick(target)) {
      queueMicrotask(() => document.getElementById(`st-tab-${target}`)?.focus());
    }
  }

  $effect(() => {
    const id = tab;
    queueMicrotask(() => document.getElementById(`st-tab-${id}`)?.scrollIntoView({ inline: 'nearest', block: 'nearest' }));
  });
</script>

<Modal bind:dialog={dlg} width="760px" height="min(640px, calc(100dvh - 24px))" maxHeight="none" overflow="hidden" fullscreenMobile labelledby="st-title" oncancel={onModalCancel} onclose={() => (app.settingsOpen = false)}>
  <div class="box">
    <header>
      <h2 id="st-title">{t('settings.title')}</h2>
      <button class="btn quiet" type="button" onclick={() => void requestClose()}>{S.close}</button>
    </header>

    <div class="tabs" role="tablist" aria-label={t('settings.tabsLabel')} aria-orientation={app.narrow ? 'horizontal' : 'vertical'}>
      {#each GROUPS as g (g.id)}
        <span class="tgroup" aria-hidden="true">{t(`settings.group.${g.id}`)}</span>
        {#each g.tabs as tb (tb.id)}
          <button type="button" role="tab" id="st-tab-{tb.id}" aria-controls="st-panel" aria-selected={tab === tb.id} tabindex={tab === tb.id ? 0 : -1}
            class:on={tab === tb.id} onclick={() => pick(tb.id)} onkeydown={onTabKey}>
            <Icon name={tb.icon} size={16} />{t(`settings.tab.${tb.id}`)}
          </button>
        {/each}
      {/each}
    </div>

    <div class="panel" id="st-panel" role="tabpanel" aria-labelledby="st-tab-{tab}" bind:this={panel}>
      {#if tab === 'theme'}
        <SettingsThemeTab />
      {:else if tab === 'chat'}
        <SettingsChatTab />
      {:else if tab === 'auto'}
        <SettingsAutoTab />
      {:else if tab === 'agents'}
        <SettingsAgentsTab bind:dirty={agentsDirty} />
      {:else if tab === 'accounts'}
        <AccountsSection />
        <section>
          <h3>{t('limits.pollSection')}</h3>
          {#if pollOn != null}
            <label class="row">
              <span>{t('limits.pollName')}<small>{t('limits.pollHint')}</small></span>
              <input class="switch" type="checkbox" role="switch" checked={pollOn} onchange={(e) => setPoll(e.currentTarget.checked)} />
            </label>
          {/if}
        </section>
        <section>
          <h3>{t('settings.accts.title')}</h3>
          <label class="row">
            <span>{t('settings.accts.hide')}<small>{t('settings.accts.hideHint')}</small></span>
            <input class="switch" type="checkbox" role="switch" checked={settings.hideDupAccounts} onchange={(e) => settings.set('hideDupAccounts', e.currentTarget.checked)} />
          </label>
        </section>
      {:else if tab === 'models'}
        <section>
          <h3>{t('settings.models.title')}</h3>
          <p class="note">{t('settings.models.note')}</p>
          <ModelManager chat={app.current} />
        </section>
        <section>
          <h3>{t('settings.models.levelsTitle')}</h3>
          <p class="note">{t('settings.models.levelsNote')}</p>
          <ModelLevels chat={app.current} />
        </section>
      {:else if tab === 'showcase'}
        <SettingsShowcaseTab />
      {:else if tab === 'server'}
        <SettingsServerTab />
      {:else if tab === 'about'}
        <About />
      {/if}
    </div>
  </div>
</Modal>

<style>
  .box {
    height: 100%;
    display: grid;
    grid-template-columns: 196px minmax(0, 1fr);
    grid-template-rows: auto minmax(0, 1fr);
    grid-template-areas: 'head head' 'tabs panel';
  }
  header {
    grid-area: head;
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 14px 16px 12px 22px;
    border-bottom: 1px solid var(--rule);
  }
  .tabs {
    grid-area: tabs;
    display: grid;
    align-content: start;
    gap: 2px;
    padding: 12px 10px;
    border-right: 1px solid var(--rule);
    background: var(--paper-sunk);
    overflow-y: auto;
  }
  .tgroup {
    padding: 10px 10px 4px;
    font-size: 11px;
    font-weight: 650;
    color: var(--ink-3);
    letter-spacing: 0.02em;
  }
  .tgroup:first-child {
    padding-top: 2px;
  }
  .tabs button {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: 8px;
    color: var(--ink-2);
    font-weight: 540;
    line-height: 1.3;
    text-align: left;
  }
  .tabs button :global(svg) {
    flex-shrink: 0;
  }
  .tabs button.on {
    background: var(--raised);
    color: var(--ink);
    box-shadow: inset 0 0 0 1px var(--rule);
  }
  .tabs button.on :global(svg) {
    color: var(--accent);
  }
  @media (hover: hover) {
    .tabs button:not(.on):hover {
      color: var(--ink);
      background: color-mix(in srgb, var(--raised) 60%, transparent);
    }
  }
  .panel {
    grid-area: panel;
    overflow-y: auto;
    padding: 20px 24px 26px;
    display: grid;
    align-content: start;
    grid-template-columns: minmax(0, 1fr);
    gap: 26px;
  }
  h2 {
    margin: 0;
    font-size: 20px;
    letter-spacing: -0.02em;
  }
  h3 {
    margin: 0 0 8px;
    font-size: 13.5px;
    color: var(--ink-2);
  }
  .note {
    color: var(--ink-3);
    font-size: 12.5px;
    margin: 0;
  }
  .row {
    display: flex;
    justify-content: space-between;
    gap: 14px;
    align-items: center;
    padding: 6px 0;
    cursor: pointer;
  }
  .row > span {
    flex: 1;
    min-width: 0;
  }
  .row small {
    display: block;
    margin-top: 2px;
    color: var(--ink-3);
    font-size: 12.5px;
    line-height: 1.45;
  }
  @media (max-width: 720px) {
    .box {
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: auto auto minmax(0, 1fr);
      grid-template-areas: 'head' 'tabs' 'panel';
    }
    header {
      padding: calc(12px + env(safe-area-inset-top)) 12px 10px 16px;
    }
    .tabs {
      display: flex;
      overflow-x: auto;
      overflow-y: hidden;
      gap: 4px;
      padding: 8px 12px;
      border-right: 0;
      border-bottom: 1px solid var(--rule);
    }
    .tgroup {
      display: none;
    }
    .tabs button {
      flex: none;
      justify-content: center;
      gap: 6px;
      height: 34px;
      padding: 0 11px;
      font-size: 13.5px;
      white-space: nowrap;
    }
    .panel {
      padding: 18px 16px calc(24px + env(safe-area-inset-bottom));
    }
  }
</style>
