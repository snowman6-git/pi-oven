<script lang="ts">
  import { app } from '../../lib/app.svelte';
  import { hasMaple } from '../../lib/maple';
  import { i18n, LANGS, setLang, t } from '../../lib/i18n.svelte';
  import { settings, type FontSize, type StreamFx } from '../../lib/settings.svelte';
  import { S } from '../../lib/strings';
  import SegmentedControl from '../ui/SegmentedControl.svelte';

  let replay = $state(0);
  let liveReplay = $state(0);

  const themes = ['dark', 'light', 'auto'] as const;
  const fonts: FontSize[] = ['small', 'normal', 'large'];
  const fxs: StreamFx[] = ['bounce', 'fade', 'ember', 'none'];

  const langOpts = $derived(LANGS.map((l) => ({ value: l.code, label: l.name, lang: l.code })));
  const themeOpts = $derived(themes.map((id) => ({ value: id, label: t(`settings.theme.${id}`) })));
  const familyOpts = $derived([
    ...(hasMaple ? [{ value: 'maple' as const, label: t('settings.font.maple'), style: "font-family: 'NxMaple', var(--font-ui)" }] : []),
    { value: 'system' as const, label: t('settings.font.system'), style: "font-family: system-ui, -apple-system, 'Noto Sans KR', sans-serif" },
  ]);
  const sizeOpts = $derived(fonts.map((id) => ({ value: id, label: t(`settings.font.${id}`) })));

  function pickFx(id: StreamFx) {
    settings.set('fx', id);
    replay++;
  }
  function pickLiveFx(id: StreamFx) {
    settings.set('liveFx', id);
    liveReplay++;
  }
</script>

<section>
  <h3>{t('settings.language')}</h3>
  <SegmentedControl options={langOpts} value={i18n.lang} label={t('settings.language')} onselect={(code) => setLang(code)} />
  <p class="note">{t('settings.languageHint')}</p>
</section>

<section>
  <h3>{S.theme}</h3>
  <SegmentedControl options={themeOpts} value={app.theme} label={S.theme} onselect={(id) => app.setTheme(id)} />
</section>

<section>
  <h3>{t('settings.font.title')}</h3>
  <SegmentedControl options={familyOpts} value={settings.family} label={t('settings.font.title')} onselect={(id) => settings.set('family', id)} />
</section>

<section>
  <h3>{t('settings.font.size')}</h3>
  <SegmentedControl options={sizeOpts} value={settings.font} label={t('settings.font.size')} onselect={(id) => settings.set('font', id)} />
</section>

<section>
  <h3>{t('settings.fx.title')}</h3>
  <div class="fx" role="radiogroup" aria-label={t('settings.fx.title')}>
    {#each fxs as f (f)}
      <button type="button" role="radio" aria-checked={settings.fx === f} class:on={settings.fx === f} onclick={() => pickFx(f)}>
        <b>{t(`settings.fx.${f}.name`)}</b><small>{t(`settings.fx.${f}.hint`)}</small>
      </button>
    {/each}
  </div>
  {#key replay}
    <p class="sample md" data-fx={settings.fx} aria-hidden="true">
      {#each t('settings.fx.sample').split(' ') as w, i}
        <span class="w" style="animation-delay:{i * 90}ms">{w}</span>{' '}
      {/each}
    </p>
  {/key}
</section>

<section>
  <h3>{t('settings.liveFx.title')}</h3>
  <div class="fx" role="radiogroup" aria-label={t('settings.liveFx.title')}>
    {#each fxs as f (f)}
      <button type="button" role="radio" aria-checked={settings.liveFx === f} class:on={settings.liveFx === f} onclick={() => pickLiveFx(f)}>
        <b>{t(`settings.fx.${f}.name`)}</b><small>{t(`settings.fx.${f}.hint`)}</small>
      </button>
    {/each}
  </div>
  {#key liveReplay}
    <p class="sample mono" data-fx={settings.liveFx} aria-hidden="true">
      {#each t('settings.liveFx.sample').split(' ') as w, i}
        <span class="w" style="animation-delay:{i * 90}ms">{w}</span>{' '}
      {/each}
    </p>
  {/key}
</section>

<style>
  h3 { margin: 0 0 8px; font-size: 13.5px; color: var(--ink-2); }
  .note, small { color: var(--ink-3); font-size: 12.5px; margin: 0; }
  .note { margin-top: 6px; }
  .fx { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px; }
  .fx button { text-align: left; padding: 10px 12px; border: 1px solid var(--rule); border-radius: 10px; display: grid; gap: 2px; }
  @media (hover: hover) { .fx button:hover { border-color: var(--ink-3); } }
  .fx button.on { border-color: var(--accent); background: var(--accent-wash); }
  .sample { margin: 12px 0 0; padding: 12px 14px; border-radius: 10px; background: var(--paper); border: 1px solid var(--rule); min-height: 3em; }
  @media (max-width: 520px) { .fx { grid-template-columns: 1fr; } }
</style>
