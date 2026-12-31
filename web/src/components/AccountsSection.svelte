<script lang="ts">
  // Settings → Accounts: who is signed in to each plan provider, the other accounts pi-oven keeps, switching between
  // them, adding one (via AccountLoginBox), and Baton Touch (via BatonSettings).
  import { t } from '../lib/i18n.svelte';
  import { api, type AccountInfo, type AccountsView } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { limits } from '../lib/limits.svelte';
  import { providerIcon, providerName } from '../lib/limits';
  import { clock } from '../lib/util';
  import Icon from './Icon.svelte';
  import AccountLoginBox from './settings/AccountLoginBox.svelte';
  import BatonSettings from './settings/BatonSettings.svelte';

  let view = $state<AccountsView | null>(null);
  let error = $state('');
  let busy = $state<string | null>(null);

  // one question at a time: on a slow link the sign-in poll must not pile up requests behind a stalled one
  let loading = false;
  async function load() {
    if (loading) return;
    loading = true;
    try {
      view = await api.accounts();
      error = '';
    } catch (e) {
      error = (e as Error).message;
    } finally {
      loading = false;
    }
  }
  // and again whenever the server says accounts changed (a sign-in finished, here or on another device)
  $effect(() => {
    void app.rev.accounts;
    void load();
  });
  // an account changed elsewhere (Baton Touch, another device): the list follows
  $effect(() => {
    if (!limits.swap) return;
    const t = setTimeout(() => void load(), 600);
    return () => clearTimeout(t);
  });
  // while a sign-in runs, its text comes in as it is printed
  const signing = $derived(view?.login?.state === 'running');
  $effect(() => {
    if (!signing) return;
    const id = setInterval(() => void load(), 1500);
    return () => clearInterval(id);
  });

  const label = (a: AccountInfo) => a.email || a.name || a.id.split(':')[1];
  const plan = (p?: string | null) => (p ? p.charAt(0).toUpperCase() + p.slice(1) : '');

  async function act(id: string, run: () => Promise<AccountsView>): Promise<boolean> {
    busy = id;
    try {
      view = await run();
      error = '';
      return true;
    } catch (e) {
      error = (e as Error).message;
      return false;
    } finally {
      busy = null;
    }
  }
  async function use(provider: string, a: AccountInfo) {
    await act(a.id, () => api.switchAccount(a.id));
    if (!error) limits.swapped(provider, label(a));
  }
  async function remove(a: AccountInfo) {
    const ok = await app.ask({ title: t('accounts.removeAsk', { who: label(a) }), body: t('accounts.removeBody'), confirm: t('accounts.remove'), danger: true });
    if (ok) await act(a.id, () => api.removeAccount(a.id));
  }
  // this server has no pseudo terminal: sign in on its terminal, then reload (the list picks the new sign-in up)
  let noTerminal = $state<string | null>(null);
  async function add(provider: string) {
    noTerminal = null;
    await act('login:' + provider, () => api.loginStart(provider));
    if (error.includes('no-terminal')) {
      noTerminal = provider;
      error = '';
    }
  }
  async function closeLogin() {
    try { await api.loginCancel(); } catch { /* already over */ }
    await load();
  }
</script>

{#if view}
  <p class="note">{t('accounts.shared')}</p>
  {#each view.providers as p (p.provider)}
    {@const icon = providerIcon(p.provider)}
    <section>
      <h3 class="ph">
        {#if icon}<Icon name={icon} size={16} />{/if}{providerName(p.provider)}
      </h3>
      {#if p.accounts.length}
        <ul class="accts">
          {#each p.accounts as a (a.id)}
            <li>
              <span class="who">
                <b data-priv="user">{label(a)}</b>
                <span class="tags">
                  {#if a.plan}<span class="tag">{plan(a.plan)}</span>{/if}
                  {#if a.current}<span class="tag on">{t('accounts.inUse')}</span>{/if}
                  {#if a.limitedUntil}<span class="lim">{t('accounts.limited', { at: clock(a.limitedUntil) })}</span>{/if}
                </span>
              </span>
              {#if !a.current}
                <button class="btn" type="button" disabled={busy !== null || !!a.limitedUntil} onclick={() => use(p.provider, a)}>{a.limitedUntil ? t('limits.useFull') : t('accounts.use')}</button>
                <button class="btn quiet" type="button" disabled={busy !== null} aria-label={t('accounts.removeLabel', { who: label(a) })} onclick={() => remove(a)}><Icon name="trash" size={14} /></button>
              {/if}
            </li>
          {/each}
        </ul>
      {:else}
        <p class="note">{t('accounts.none')}</p>
      {/if}
      {#if view.login?.provider === p.provider}
        <AccountLoginBox login={view.login} onreload={() => void load()} onclose={closeLogin} onerror={(msg) => (error = msg)} />
      {:else if noTerminal === p.provider}
        <div class="login">
          <p class="note">{t('accounts.noTerminal', { provider: p.provider })}</p>
          <button class="btn" type="button" onclick={() => { noTerminal = null; void load(); }}>{t('accounts.reload')}</button>
        </div>
      {:else}
        <button class="btn add" type="button" disabled={busy !== null || signing} onclick={() => add(p.provider)}><Icon name="plus" size={14} />{t('accounts.add')}</button>
      {/if}
    </section>
  {/each}
  <BatonSettings {view} onact={act} />
{:else if !error}
  <p class="note">{t('accounts.loading')}</p>
{/if}
{#if error}<p class="note err" role="alert">{error}</p>{/if}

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
  .note.err {
    color: var(--bad);
  }
  .ph {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .accts {
    list-style: none;
    margin: 0 0 10px;
    padding: 0;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--rule);
    border-radius: 10px;
    overflow: hidden;
  }
  .accts li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px 12px;
    min-width: 0;
  }
  .accts li + li {
    border-top: 1px solid var(--rule);
  }
  .who {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .who b {
    font-weight: 560;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tags {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .tag {
    font-size: 11px;
    padding: 1px 7px;
    border-radius: 999px;
    background: var(--rule);
    color: var(--ink-2);
  }
  .tag.on {
    background: var(--accent-wash);
    color: var(--accent);
  }
  .lim {
    font-size: 12px;
    color: var(--heat);
  }
  .add {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .login {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border: 1px solid var(--rule);
    border-radius: 10px;
    background: var(--paper-sunk);
  }
</style>
