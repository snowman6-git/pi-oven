<script lang="ts">
  import { app } from '../../lib/app.svelte';
  import { t } from '../../lib/i18n.svelte';
  import { S } from '../../lib/strings';
  import UpdateCard from '../UpdateCard.svelte';

  let {
    offerShown,
    showUpd,
    updSummary,
    onstart,
  }: {
    offerShown: boolean;
    showUpd: boolean;
    updSummary: string;
    onstart: () => void;
  } = $props();

  const upd = $derived(app.updates);
</script>

{#if app.ovenNotice || showUpd}
  <div class="cards">
    {#if app.ovenNotice}
      {#if app.ovenPhase === 'applying' || app.ovenPhase === 'restarting'}
        <UpdateCard state="busy" title={app.ovenPhase === 'applying' ? t('oven.applying') : t('oven.restarting')} detail={app.oven?.latest ?? ''} mono />
      {:else if app.ovenPhase === 'failed'}
        <UpdateCard state="bad" title={t('oven.failed')} detail={app.ovenError} onopen={() => app.openSettings('about')} onclose={() => (app.ovenPhase = 'idle')} />
      {:else if app.oven}
        <UpdateCard title={t('oven.newBuild')} detail={t('oven.cardDetail', { from: app.oven.current?.slice(0, 7) ?? '?', to: app.oven.latest?.slice(0, 7) ?? '' })} detailTitle="{app.oven.current ?? '?'} → {app.oven.latest}" mono onopen={() => app.openSettings('about')}
          action={{ label: S.update, run: () => app.ovenUpdate() }} onclose={() => app.dismissOven()} />
      {/if}
    {/if}
    {#if showUpd}
      {#if upd.running}
        <UpdateCard state="busy" title={S.updating} detail={updSummary || 'pi update'} />
      {:else if upd.result && !upd.result.ok}
        <UpdateCard state="bad" title={S.updateFailed} action={upd.offer ? { label: S.retry, run: onstart, primary: false } : undefined} onclose={() => (app.updates.result = null)}>
          {#snippet extra()}<details class="out"><summary>{S.updateOutput}</summary><pre>{upd.result?.output || '—'}</pre></details>{/snippet}
        </UpdateCard>
      {:else if upd.result}
        <UpdateCard state="done" title={S.updated} detail={app.chats.length ? S.updatedRestart : S.updatedNew}
          action={app.chats.length ? { label: S.restartSessions, run: () => app.restartIdle(), icon: 'refresh' } : undefined} onclose={() => (app.updates.result = null)} />
      {:else if upd.offer && offerShown}
        <UpdateCard title={S.updateAvailable} detail={updSummary} detailTitle={[...(upd.offer.pi ? [`pi ${upd.offer.pi[0]} → ${upd.offer.pi[1]}`] : []), ...upd.offer.extensions].join('\n')}
          onopen={() => app.openSettings('about')} action={{ label: S.update, run: onstart }} onclose={() => app.dismissPi()} />
      {/if}
    {/if}
  </div>
{/if}

<style>
  .cards {
    display: grid;
    gap: 8px;
    margin: 0 10px 10px;
  }
  .out summary {
    font-size: 12px;
    color: var(--ink-3);
    cursor: pointer;
  }
  .out pre {
    margin: 6px 0 0;
    max-height: 160px;
    overflow: auto;
    font-family: var(--font-mono);
    font-size: 11px;
    white-space: pre-wrap;
    word-break: break-all;
    color: var(--ink-2);
  }
</style>
