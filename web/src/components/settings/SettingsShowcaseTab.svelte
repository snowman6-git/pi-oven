<script lang="ts">
  import { PARTS, showcase } from '../../lib/showcase.svelte';
  import { t } from '../../lib/i18n.svelte';
  import SegmentedControl from '../ui/SegmentedControl.svelte';

  const styleOpts = $derived([
    { value: 'example' as const, label: t('settings.showcase.example') },
    { value: 'blur' as const, label: t('settings.showcase.blur') },
  ]);
</script>

<section>
  <h3>{t('settings.showcase.title')}</h3>
  <p class="note">{t('settings.showcase.note')}</p>
  <label class="row">
    <span><b>{t('settings.showcase.on')}</b></span>
    <input class="switch" type="checkbox" role="switch" checked={showcase.on} onchange={(e) => showcase.setOn(e.currentTarget.checked)} />
  </label>
  <SegmentedControl options={styleOpts} value={showcase.style} label={t('settings.showcase.style')} disabled={!showcase.on} onselect={(s) => showcase.setStyle(s)} />
  <div class="subs" class:off={!showcase.on} role="group" aria-label={t('settings.showcase.parts')}>
    {#each PARTS as p (p.id)}
      <label class="row sub">
        <span>{t(`showcase.${p.id}.label`)}<small>{t(`showcase.${p.id}.hint`)}</small></span>
        <input class="switch" type="checkbox" role="switch" checked={showcase.parts[p.id]} disabled={!showcase.on} onchange={(e) => showcase.set(p.id, e.currentTarget.checked)} />
      </label>
    {/each}
  </div>
</section>

<style>
  h3 { margin: 0 0 8px; font-size: 13.5px; color: var(--ink-2); }
  .note { color: var(--ink-3); font-size: 12.5px; margin: 0 0 6px; }
  .row { display: flex; justify-content: space-between; gap: 14px; align-items: center; padding: 6px 0; cursor: pointer; }
  .row > span { flex: 1; min-width: 0; }
  .subs { display: grid; gap: 2px; margin: 10px 0 0 26px; padding-left: 12px; border-left: 1px solid var(--rule); }
  .subs.off { opacity: 0.55; }
  .row.sub { align-items: flex-start; }
  .row.sub small { display: block; margin-top: 1px; font-size: 12px; line-height: 1.45; color: var(--ink-3); }
</style>
