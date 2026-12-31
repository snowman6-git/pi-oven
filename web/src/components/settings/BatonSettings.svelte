<script lang="ts">
  // Baton Touch settings: automatic account & cross-provider model handoff when a subscription hits its limit.
  import { api, type AccountsView, type BatonTarget } from '../../lib/api';
  import { app } from '../../lib/app.svelte';
  import { t } from '../../lib/i18n.svelte';
  import { providerIcon, providerName } from '../../lib/limits';
  import Icon from '../Icon.svelte';

  let {
    view,
    onact,
  }: {
    view: AccountsView;
    onact: (id: string, run: () => Promise<AccountsView>) => Promise<boolean>;
  } = $props();

  // other providers Baton Touch may hand over to: deduplicated across open sessions
  const models = $derived(app.allModels);
  const others = $derived([...new Set(models.map((m) => m.provider))]);
  const modelsOf = (p: string) => models.filter((m) => m.provider === p);
  const target = (p: string) => view.targets.find((t) => t.provider === p);

  function setTargets(next: BatonTarget[]) {
    void onact('baton', () => api.setBaton({ targets: next }));
  }
  function allow(p: string, on: boolean) {
    const now = view.targets;
    setTargets(on ? [...now.filter((t) => t.provider !== p), { provider: p, model: modelsOf(p)[0]?.id ?? '' }] : now.filter((t) => t.provider !== p));
  }
  function pick(p: string, model: string) {
    setTargets(view.targets.map((t) => (t.provider === p ? { ...t, model } : t)));
  }
</script>

<section>
  <h3>Baton Touch</h3>
  <label class="row">
    <span>{t('accounts.baton')}<small>{t('accounts.batonHint')}</small></span>
    <input class="switch" type="checkbox" role="switch" checked={view.batonTouch} onchange={(e) => { const box = e.currentTarget; const on = box.checked; void onact('baton', () => api.setBaton({ enabled: on })).then((ok) => { if (!ok) box.checked = !on; }); }} />
  </label>
  <label class="row">
    <span>{t('accounts.cross')}<small>{t('accounts.crossHint')}</small></span>
    <input class="switch" type="checkbox" role="switch" disabled={!view.batonTouch} checked={view.crossProvider} onchange={(e) => { const box = e.currentTarget; const on = box.checked; void onact('baton', () => api.setBaton({ crossProvider: on })).then((ok) => { if (!ok) box.checked = !on; }); }} />
  </label>
  {#if view.batonTouch && view.crossProvider}
    {#if others.length}
      <ul class="targets">
        {#each others as p (p)}
          {@const tg = target(p)}
          {@const icon = providerIcon(p)}
          <li>
            <label class="trow">
              <span class="tname">{#if icon}<Icon name={icon} size={14} />{/if}<span data-priv="hosts">{providerName(p)}</span>{#if tg}<span class="ord">{view.targets.indexOf(tg) + 1}</span>{/if}</span>
              <input class="switch" type="checkbox" role="switch" checked={!!tg} onchange={(e) => allow(p, e.currentTarget.checked)} />
            </label>
            {#if tg}
              <select class="field" aria-label={t('accounts.crossModel', { provider: providerName(p) })} value={tg.model} onchange={(e) => pick(p, e.currentTarget.value)}>
                {#each modelsOf(p) as m (m.id)}<option value={m.id}>{m.name ?? m.id}</option>{/each}
              </select>
            {/if}
          </li>
        {/each}
      </ul>
      <p class="note">{t('accounts.crossOrder')}</p>
      <label class="row">
        <span>{t('accounts.home')}<small>{t('accounts.homeHint')}</small></span>
        <input class="switch" type="checkbox" role="switch" checked={view.returnHome} onchange={(e) => { const box = e.currentTarget; const on = box.checked; void onact('baton', () => api.setBaton({ returnHome: on })).then((ok) => { if (!ok) box.checked = !on; }); }} />
      </label>
    {:else}
      <p class="note">{t('accounts.crossNoModels')}</p>
    {/if}
  {/if}
</section>

<style>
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
    line-height: 1.5;
  }
  .targets {
    list-style: none;
    margin: 4px 0 8px;
    padding: 0 0 0 14px;
    border-left: 2px solid var(--rule);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .targets li {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .trow {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 4px 0;
    cursor: pointer;
  }
  .tname {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
    font-size: 13.5px;
  }
  .ord {
    font-size: 11px;
    padding: 0 6px;
    border-radius: 999px;
    background: var(--accent-wash);
    color: var(--accent);
    font-variant-numeric: tabular-nums;
  }
  .targets select {
    max-width: 100%;
  }
</style>
