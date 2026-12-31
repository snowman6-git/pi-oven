<script lang="ts">
  import { t } from '../lib/i18n.svelte';
  import { app } from '../lib/app.svelte';
  import { serverUrl } from '../lib/settings.svelte';
  import { S } from '../lib/strings';
  import Icon from './Icon.svelte';
  let token = $state('');
  // Only the app (desktop or phone) sets this: the way back to choosing another server.
  const back = (window as unknown as { __piOvenBack?: () => void }).__piOvenBack;

  function useThisPage() {
    serverUrl.value = '';
    void app.boot();
  }
</script>

<main>
  {#if back}
    <button type="button" class="icon-btn back" onclick={back} aria-label={S.tokenBack} title={S.tokenBack}><Icon name="left" size={20} /></button>
  {/if}
  <form onsubmit={(e) => { e.preventDefault(); void app.submitToken(token); }}>
    <h1><img src="/logo.svg" alt="" width="44" height="44" />pi-oven</h1>
    <h2>{S.tokenTitle}</h2>
    <p>{S.tokenHelp}</p>
    <input class="field mono" type="password" autocomplete="off" bind:value={token} aria-label={t('gate.field')} placeholder={t('gate.field')} aria-invalid={app.error === 'wrong'} />
    {#if app.error === 'wrong'}<p class="err" role="alert">{S.tokenWrong}</p>{/if}
    {#if app.error === 'locked'}<p class="err" role="alert">{S.tokenLocked}</p>{/if}
    <button class="btn primary" type="submit" disabled={!token.trim()}>{S.tokenSubmit}</button>
    {#if !back && serverUrl.value}
      <button class="btn quiet" type="button" onclick={useThisPage}>{S.serverReset}</button>
    {/if}
  </form>
</main>

<style>
  main {
    height: 100%;
    display: grid;
    place-items: center;
    padding: 24px;
    position: relative;
  }
  .back {
    position: absolute;
    top: calc(12px + env(safe-area-inset-top));
    left: calc(12px + env(safe-area-inset-left));
    width: 40px;
    height: 40px;
  }
  form {
    width: min(400px, 100%);
    display: grid;
    gap: 12px;
  }
  h1 {
    margin: 0 0 16px;
    font-size: 44px;
    letter-spacing: -0.05em;
    line-height: 1;
    display: flex;
    align-items: center;
    gap: 12px;
  }
  h2 {
    margin: 0;
    font-size: 20px;
  }
  p {
    margin: 0;
    color: var(--ink-2);
  }
  .err {
    color: var(--bad);
  }
  .btn {
    justify-content: center;
    height: 38px;
  }
</style>
