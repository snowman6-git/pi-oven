<script lang="ts">
  // Server-side `pi auth login --no-browser` terminal box inside Settings → Accounts.
  import { onDestroy } from 'svelte';
  import { api, type AccountsView } from '../../lib/api';
  import { app } from '../../lib/app.svelte';
  import { t } from '../../lib/i18n.svelte';
  import Icon from '../Icon.svelte';

  let {
    login,
    onreload,
    onclose,
    onerror,
  }: {
    login: NonNullable<AccountsView['login']>;
    onreload: () => void;
    onclose: () => void;
    onerror: (msg: string) => void;
  } = $props();

  let code = $state('');
  let reloadTimer: ReturnType<typeof setTimeout> | undefined;
  onDestroy(() => clearTimeout(reloadTimer));

  // the sign-in address, apart from the rest of the text: a copy button, a link, and the whole of it to select by hand
  // (a phone may not open it from here: the app's WebView, or a sign-in such as Google's that refuses to run inside one)
  const URL_RE = /https:\/\/[^\s"'<>)\]]+/;
  const cleanUrl = (u: string) => u.replace(/[.,;:!?]+$/, '');
  const linkOf = (lines: string[]) => {
    const hit = lines.map((l) => l.match(URL_RE)?.[0]).find(Boolean);
    return hit ? cleanUrl(hit) : null;
  };
  const textLines = (lines: string[]) => lines.filter((l) => !URL_RE.test(l));

  async function send() {
    const text = code.trim();
    if (!text) return;
    try {
      await api.loginInput(text);
      code = '';
      clearTimeout(reloadTimer);
      reloadTimer = setTimeout(onreload, 800);
    } catch (e) {
      onerror((e as Error).message);
    }
  }
</script>

<div class="login" class:bad={login.state === 'failed'}>
  {#if login.lines.length}
    {@const link = linkOf(login.lines)}
    <pre class="term" data-priv="secrets">{textLines(login.lines).join('\n')}</pre>
    {#if link && login.state === 'running'}
      <div class="link">
        <div class="lbtns">
          <button class="btn primary" type="button" onclick={() => app.copy(link, t('accounts.linkCopied'))}><Icon name="copy" size={14} />{t('accounts.copyLink')}</button>
          <a class="btn" href={link} target="_blank" rel="noopener noreferrer"><Icon name="external" size={14} />{t('accounts.openLink')}</a>
        </div>
        <textarea class="field mono url" readonly rows="3" aria-label={t('accounts.linkLabel')} data-priv="secrets" onfocus={(e) => e.currentTarget.select()}>{link}</textarea>
        <p class="note">{t('accounts.linkHint')}</p>
      </div>
    {/if}
  {:else if login.state === 'running'}
    <p class="note">{t('accounts.starting')}</p>
  {/if}
  {#if login.state === 'running'}
    <form class="code" onsubmit={(e) => { e.preventDefault(); void send(); }}>
      <input class="field mono" bind:value={code} placeholder={t('accounts.codePh')} autocomplete="off" spellcheck="false" aria-label={t('accounts.codeLabel')} />
      <button class="btn primary" type="submit" disabled={!code.trim()}>{t('accounts.send')}</button>
      <button class="btn quiet" type="button" onclick={onclose}>{t('accounts.cancel')}</button>
    </form>
  {:else}
    <p class="note" class:err={login.state === 'failed'}>{login.state === 'done' ? t('accounts.added') : t('accounts.failed', { why: login.error ?? '' })}</p>
    <button class="btn quiet" type="button" onclick={onclose}>{t('accounts.close')}</button>
  {/if}
</div>

<style>
  .login {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border: 1px solid var(--rule);
    border-radius: 10px;
    background: var(--paper-sunk);
  }
  .login.bad {
    border-color: color-mix(in srgb, var(--bad) 45%, var(--rule));
  }
  .term {
    margin: 0;
    max-height: 220px;
    overflow: auto;
    font-family: var(--font-mono);
    font-size: 12px;
    line-height: 1.55;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    color: var(--ink-2);
  }
  .link {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 8px 0;
  }
  .lbtns {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .lbtns .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    text-decoration: none;
  }
  .url {
    width: 100%;
    resize: none;
    font-size: 11.5px;
    line-height: 1.45;
    word-break: break-all;
  }
  .code {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .code .field {
    flex: 1 1 200px;
    min-width: 0;
  }
  .note {
    color: var(--ink-3);
    font-size: 12.5px;
    margin: 0;
  }
  .note.err {
    color: var(--bad);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
