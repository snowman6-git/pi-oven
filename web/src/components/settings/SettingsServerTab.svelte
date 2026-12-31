<script lang="ts">
  import { api, auth, type AuthSession } from '../../lib/api';
  import { app } from '../../lib/app.svelte';
  import { t } from '../../lib/i18n.svelte';
  import { serverUrl } from '../../lib/settings.svelte';
  import { showcase } from '../../lib/showcase.svelte';
  import { S } from '../../lib/strings';
  import { relativeTime } from '../../lib/util';

  let server = $state(serverUrl.value);
  let devices = $state<{ current: string | null; sessions: AuthSession[] } | null>(null);
  let devicesError = $state(false);
  const back = (window as unknown as { __piOvenBack?: () => void }).__piOvenBack;

  $effect(() => {
    void app.rev.auth;
    if (!auth.token) return;
    api.authSessions().then((d) => { devices = d; devicesError = false; }, () => (devicesError = true));
  });

  async function saveServer() {
    const next = server.trim().replace(/\/+$/, '');
    if (next === serverUrl.value) return;
    if (next) {
      const c = new AbortController();
      const timer = setTimeout(() => c.abort(), 5000);
      try {
        await fetch(next, { mode: 'no-cors', signal: c.signal, cache: 'no-store' });
      } catch {
        app.flash(S.serverUnreachable);
        return;
      } finally {
        clearTimeout(timer);
      }
    }
    serverUrl.value = next;
    location.reload();
  }

  async function revoke(d: AuthSession) {
    const self = d.id === devices?.current;
    const ok = await app.ask({
      title: t('settings.devices.revokeAsk', { name: showcase.text(d.device) }),
      body: self ? t('settings.devices.revokeSelf') : t('settings.devices.revokeBody'),
      confirm: t('settings.devices.revoke'),
      danger: true,
    });
    if (!ok) return;
    try { await api.revokeSession(d.id); } catch { app.flash(t('settings.devices.failed')); return; }
    if (self) { auth.token = null; location.reload(); }
  }

  async function signOut() {
    const ok = await app.ask({ title: t('settings.server.signOutAsk'), body: t('settings.server.signOutBody'), confirm: t('settings.server.signOut'), danger: true });
    if (!ok) return;
    await api.logout().catch(() => {});
    auth.token = null;
    location.reload();
  }
</script>

<section>
  <h3>{t('settings.server.current')}</h3>
  <p class="cur">
    <span class="mono" data-priv="hosts">{showcase.text(serverUrl.value || location.origin)}</span>
    <small>{serverUrl.value ? '' : t('settings.server.thisPage')}{auth.token ? `${serverUrl.value ? '' : ' · '}${t('settings.server.signedIn')}` : ''}</small>
  </p>
  {#if auth.token}<button class="btn out" type="button" onclick={signOut}>{t('settings.server.signOut')}</button>{/if}
</section>

{#if auth.token}
  <section>
    <h3>{t('settings.devices.title')}</h3>
    <p class="note">{t('settings.devices.note')}</p>
    {#if devicesError}<p class="note err">{t('settings.devices.failed')}</p>{/if}
    {#if devices}
      <ul class="devs">
        {#each devices.sessions as d (d.id)}
          <li>
            <span class="who">
              <b data-priv="hosts">{showcase.text(d.device)}</b>
              <small>{relativeTime(d.lastUsedAt)}{d.id === devices.current ? ` · ${t('settings.devices.thisOne')}` : ''}</small>
            </span>
            <button class="btn quiet" type="button" onclick={() => revoke(d)}>{t('settings.devices.revoke')}</button>
          </li>
        {/each}
      </ul>
    {/if}
  </section>
{/if}

<section>
  <h3>{t('settings.server.switchTo')}</h3>
  {#if back}
    <p class="note">{t('settings.server.appNote')}</p>
    <button class="btn" type="button" onclick={back}>{t('settings.server.pick')}</button>
  {:else}
    <p class="note">{t('settings.server.note')}</p>
    <div class="srv">
      <input class="field mono" data-priv="hosts" bind:value={server} placeholder={serverUrl.value || location.origin} spellcheck="false" aria-label={t('settings.server.title')}
        onkeydown={(e) => e.key === 'Enter' && saveServer()} />
      <button class="btn" type="button" onclick={saveServer}>{t('settings.server.apply')}</button>
    </div>
    {#if serverUrl.value}<button class="btn quiet" type="button" onclick={() => ((server = ''), saveServer())}>{S.serverReset}</button>{/if}
  {/if}
</section>

<style>
  h3 { margin: 0 0 8px; font-size: 13.5px; color: var(--ink-2); }
  .note { color: var(--ink-3); font-size: 12.5px; margin: 0; }
  .note.err { color: var(--bad); }
  .note + .btn { margin-top: 8px; }
  .out { margin-top: 8px; }
  .cur { display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 10px; margin: 0; font-size: 14px; overflow-wrap: anywhere; }
  .cur small { color: var(--ink-3); font-size: 12px; display: block; margin-top: 2px; line-height: 1.45; }
  .devs { list-style: none; margin: 8px 0 0; padding: 0; display: grid; gap: 6px; }
  .devs li { display: flex; align-items: center; gap: 10px; padding: 8px 10px; border: 1px solid var(--rule); border-radius: 10px; }
  .who { flex: 1; min-width: 0; display: grid; gap: 2px; }
  .who b { font-size: 14px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .who small { color: var(--ink-3); font-size: 12px; }
  .devs .btn { flex: none; white-space: nowrap; }
  .srv { display: flex; gap: 8px; margin-top: 8px; }
  .srv .btn { flex: none; white-space: nowrap; }
</style>
