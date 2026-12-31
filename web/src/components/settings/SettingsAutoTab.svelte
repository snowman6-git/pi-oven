<script lang="ts">
  import { api, type AutoCompactSettings, type LongMode, type PiCompaction, type ResumeSettings } from '../../lib/api';
  import { app } from '../../lib/app.svelte';
  import { t } from '../../lib/i18n.svelte';
  import { tokens } from '../../lib/rest';
  import { S } from '../../lib/strings';
  import PresetInput from '../PresetInput.svelte';
  import SegmentedControl from '../ui/SegmentedControl.svelte';

  let longMode = $state<LongMode | null>(null);
  let longError = $state('');
  $effect(() => { void app.rev.settings; api.longMode().then((m) => (longMode = m)).catch((e) => (longError = (e as Error).message)); });

  let cache = $state<{ enabled: boolean; fromEnv: boolean } | null>(null);
  let cacheError = $state('');
  $effect(() => { void app.rev.settings; api.claudeCache().then((c) => (cache = c)).catch(() => {}); });
  async function setCache(on: boolean) {
    try { cache = await api.setClaudeCache(on); cacheError = ''; } catch (e) { cacheError = (e as Error).message; }
  }

  const hasLens = $derived(!!app.current?.hasLens || app.chats.some((c) => c.hasLens));
  let lens = $state<{ inject: boolean; fromEnv: boolean } | null>(null);
  let lensError = $state('');
  let lensChanged = $state(false);
  $effect(() => { void app.rev.settings; if (!hasLens) return; api.lensSettings().then((l) => (lens = l)).catch(() => {}); });
  async function setLens(on: boolean) {
    try { lens = await api.setLens(on); lensError = ''; lensChanged = true; } catch (e) { lensError = (e as Error).message; }
  }
  async function restartForLens() {
    app.settingsOpen = false;
    await app.restartIdle();
  }

  let ac = $state<AutoCompactSettings | null>(null);
  let keep = $state<PiCompaction | null>(null);
  let acError = $state('');
  let customText = $state('');
  let idleStr = $state(''), minStr = $state(''), pctStr = $state(''), keepStr = $state('');
  const acSync = (a: AutoCompactSettings) => { idleStr = String(a.idleMinutes); minStr = String(a.minTokens); pctStr = String(a.limitPercent); };
  $effect(() => { void app.rev.settings; api.autoCompact().then((a) => { ac = a; acSync(a); if (a.limitAction === 'custom') customText = a.limitPrompt; }).catch((e) => (acError = (e as Error).message)); });
  $effect(() => { void app.rev.settings; api.piCompaction().then((k) => { keep = k; keepStr = String(k.keepRecentTokens ?? k.default); acError = ''; }).catch((e) => (acError = (e as Error).message)); });
  const whole = (s: string) => Number(s.replace(/[,\s]/g, '') || NaN);
  async function saveAc(patch: Partial<AutoCompactSettings> = {}) {
    if (!ac) return;
    const next = { ...ac, idleMinutes: whole(idleStr), minTokens: whole(minStr), limitPercent: whole(pctStr), ...patch };
    if (![next.idleMinutes, next.minTokens, next.limitPercent].every(Number.isInteger)) { acError = t('compact.badNumber'); acSync(ac); return; }
    if (next.limitAction === 'summary' || next.limitAction === 'commit') next.limitPrompt = t(next.limitAction === 'summary' ? 'compact.prompt.summary' : 'compact.prompt.commit');
    else if (next.limitAction === 'custom') next.limitPrompt = (patch.limitPrompt ?? customText) || t('compact.prompt.custom');
    try { ac = await api.setAutoCompact(next); acError = ''; } catch (e) { acError = (e as Error).message; }
    if (ac) acSync(ac);
  }
  async function saveKeep() {
    const n = whole(keepStr);
    if (!Number.isInteger(n) || n < 1) { acError = t('compact.badNumber'); if (keep) keepStr = String(keep.keepRecentTokens ?? keep.default); return; }
    try { keep = await api.setPiCompaction(n); acError = ''; } catch (e) { acError = (e as Error).message; }
  }

  const idlePresets = $derived([{ value: 30, label: t('compact.idle.min', { n: 30 }), desc: t('compact.idle.d30') }, { value: 50, label: t('compact.idle.min', { n: 50 }), desc: t('compact.idle.d50') }, { value: 55, label: t('compact.idle.min', { n: 55 }), desc: t('compact.idle.d55') }]);
  const minPresets = $derived([{ value: 50_000, label: tokens(50_000), desc: t('compact.min.d50000') }, { value: 120_000, label: tokens(120_000), desc: t('compact.min.d120000') }, { value: 200_000, label: tokens(200_000), desc: t('compact.min.d200000') }]);
  const keepPresets = $derived([{ value: 4_000, label: tokens(4_000), desc: t('compact.keep.d4000') }, { value: 20_000, label: tokens(20_000), desc: t('compact.keep.d20000') }, { value: 40_000, label: tokens(40_000), desc: t('compact.keep.d40000') }]);
  const pctPresets = $derived([{ value: 25, label: '25%', desc: t('compact.pct.d25') }, { value: 15, label: '15%', desc: t('compact.pct.d15') }, { value: 10, label: '10%', desc: t('compact.pct.d10') }]);
  const modeOpts = $derived([
    { value: 'default' as const, label: t('compact.mode.default') },
    { value: 'last_page' as const, label: t('compact.mode.lastPage') },
  ]);

  const modelGroups = $derived.by(() => {
    const by = new Map<string, { id: string; name: string }[]>();
    for (const m of app.allModels) by.set(m.provider, [...(by.get(m.provider) ?? []), { id: m.id, name: m.name ?? m.id }]);
    return [...by.entries()];
  });
  const modelKnown = $derived(!ac?.model || modelGroups.some(([p, ms]) => ms.some((m) => `${p}/${m.id}` === ac?.model)));

  let resumeSet = $state<ResumeSettings | null>(null);
  let resumeText = $state('');
  let resumeError = $state('');
  $effect(() => {
    void app.rev.settings;
    api.resumeSettings().then((s) => {
      if (!resumeSet || resumeText === resumeSet.text) resumeText = s.text;
      resumeSet = s;
    }).catch((e) => (resumeError = (e as Error).message));
  });
  async function saveResume(enabled: boolean, text: string) {
    resumeError = '';
    const clean = text.trim() || t('resume.default');
    try { resumeSet = await api.setResumeSettings({ enabled, text: clean }); resumeText = resumeSet.text; }
    catch (e) { resumeError = (e as Error).message; }
  }
  async function toggleLong(box: HTMLInputElement) {
    longError = '';
    try { longMode = await api.setLongMode(box.checked); }
    catch (e) { box.checked = !box.checked; longError = (e as Error).message; }
  }
</script>

<section>
  <h3>{t('settings.retry.title')}</h3>
  <label class="row">
    <span>{t('long.name')}<small>{t('settings.retry.hint')}</small></span>
    <input class="switch" type="checkbox" role="switch" disabled={!longMode?.available} checked={longMode?.enabled ?? false} onchange={(e) => toggleLong(e.currentTarget)} />
  </label>
  {#if longMode && !longMode.available}<p class="note">{t('settings.retry.unavailable')}</p>{/if}
  {#if longError}<p class="note err">{longError}</p>{/if}
</section>

<section>
  <h3>{t('resume.title')}</h3>
  <label class="row">
    <span>{t('resume.name')}<small>{t('resume.hint')}</small></span>
    <input class="switch" type="checkbox" role="switch" disabled={!resumeSet} checked={resumeSet?.enabled ?? false} onchange={(e) => saveResume(e.currentTarget.checked, resumeText)} />
  </label>
  <label class="textrow">
    <span>{t('resume.textLabel')}</span>
    <input class="field" type="text" maxlength="2000" disabled={!resumeSet?.enabled} bind:value={resumeText} placeholder={t('resume.default')}
      onchange={() => resumeSet && saveResume(resumeSet.enabled, resumeText)}
      onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing) (e.currentTarget as HTMLInputElement).blur(); }} />
  </label>
  {#if resumeError}<p class="note err">{resumeError}</p>{/if}
</section>

<section>
  <h3>{t('compact.title')}</h3>
  {#if ac}
    <label class="row">
      <span>{t('compact.idle.name')}<small>{t('compact.idle.hint')}</small></span>
      <input class="switch" type="checkbox" role="switch" checked={ac.idleEnabled} onchange={(e) => saveAc({ idleEnabled: e.currentTarget.checked })} />
    </label>
    <div class="textrow">
      <span>{t('compact.idle.wait')}<small class="sub">{t('compact.idle.waitHint')}</small></span>
      <PresetInput bind:value={idleStr} presets={idlePresets} label={t('compact.idle.wait')} onchange={() => saveAc()} />
    </div>
    <div class="textrow">
      <span>{t('compact.min.name')}<small class="sub">{t('compact.min.hint')}</small></span>
      <PresetInput bind:value={minStr} presets={minPresets} label={t('compact.min.name')} onchange={() => saveAc()} />
    </div>
    <div class="textrow">
      <span>{t('compact.keep.name')}<small class="sub">{t('compact.keep.hint')}</small></span>
      <PresetInput bind:value={keepStr} presets={keepPresets} label={t('compact.keep.name')} onchange={saveKeep} />
    </div>
    <div class="textrow">
      <span>{t('compact.mode.name')}<small class="sub">{t(ac.mode === 'last_page' ? 'compact.mode.lastPageHint' : 'compact.mode.defaultHint')}</small></span>
      <div class="seg-wrap">
        <SegmentedControl options={modeOpts} value={ac.mode} label={t('compact.mode.name')} onselect={(mode) => saveAc({ mode })} />
      </div>
    </div>
    <label class="textrow">
      <span>{t('compact.model.name')}<small class="sub">{t('compact.model.hint')}</small></span>
      <select class="field" value={ac.model ?? ''} onchange={(e) => saveAc({ model: e.currentTarget.value || null })}>
        <option value="">{t('compact.model.current')}</option>
        {#if !modelKnown}<option value={ac.model}>{ac.model}</option>{/if}
        {#each modelGroups as [provider, ms] (provider)}
          <optgroup label={provider}>
            {#each ms as m (m.id)}<option value={`${provider}/${m.id}`}>{m.name}</option>{/each}
          </optgroup>
        {/each}
      </select>
    </label>
    {#if ac.mode === 'last_page' && ac.model}<p class="note">{t('compact.mode.modelFallback')}</p>{/if}
  {/if}
  {#if acError}<p class="note err">{acError}</p>{/if}
</section>

<section>
  <h3>{t('compact.limit.title')}</h3>
  {#if ac}
    <label class="row">
      <span>{t('compact.limit.name')}<small>{t('compact.limit.hint')}</small></span>
      <input class="switch" type="checkbox" role="switch" checked={ac.limitEnabled} onchange={(e) => saveAc({ limitEnabled: e.currentTarget.checked })} />
    </label>
    <div class="textrow">
      <span>{t('compact.limit.pct')}<small class="sub">{t('compact.limit.pctHint')}</small></span>
      <PresetInput bind:value={pctStr} presets={pctPresets} label={t('compact.limit.pct')} onchange={() => saveAc()} />
    </div>
    <label class="textrow">
      <span>{t('compact.limit.action')}</span>
      <select class="field" value={ac.limitAction} onchange={(e) => saveAc({ limitAction: e.currentTarget.value as AutoCompactSettings['limitAction'] })}>
        <option value="compact">{t('compact.limit.a.compact')}</option>
        <option value="summary">{t('compact.limit.a.summary')}</option>
        <option value="commit">{t('compact.limit.a.commit')}</option>
        <option value="custom">{t('compact.limit.a.custom')}</option>
      </select>
    </label>
    {#if ac.limitAction === 'summary' || ac.limitAction === 'commit'}
      <pre class="preview">{t(ac.limitAction === 'summary' ? 'compact.prompt.summary' : 'compact.prompt.commit')}</pre>
    {:else if ac.limitAction === 'custom'}
      <textarea class="field" rows="4" maxlength="8000" aria-label={t('compact.limit.a.custom')} bind:value={customText} onchange={() => saveAc({ limitPrompt: customText })}></textarea>
    {/if}
    <p class="note">{t('compact.limit.note')}</p>
  {/if}
</section>

<section>
  <h3>{t('settings.cache.title')}</h3>
  {#if cache}
    <label class="row">
      <span>{t('settings.cache.name')}<small>{t('settings.cache.hint')}</small></span>
      <input class="switch" type="checkbox" role="switch" disabled={cache.fromEnv} checked={cache.enabled} onchange={(e) => setCache(e.currentTarget.checked)} />
    </label>
    {#if cache.fromEnv}<p class="note">{t('settings.cache.fromEnv')}</p>{/if}
  {/if}
  {#if cacheError}<p class="note err">{cacheError}</p>{/if}
</section>

{#if hasLens}
  <section>
    <h3>{t('settings.lens.title')}</h3>
    {#if lens}
      <label class="row">
        <span>{t('settings.lens.name')}<small>{t('settings.lens.hint')}</small></span>
        <input class="switch" type="checkbox" role="switch" disabled={lens.fromEnv} checked={lens.inject} onchange={(e) => setLens(e.currentTarget.checked)} />
      </label>
      {#if lens.fromEnv}<p class="note">{t('settings.lens.fromEnv')}</p>{/if}
      {#if lensChanged && !lens.fromEnv}<p class="note">{t('settings.lens.restart')} <button class="btn" type="button" onclick={restartForLens}>{S.restart}</button></p>{/if}
    {/if}
    {#if lensError}<p class="note err">{lensError}</p>{/if}
  </section>
{/if}

<style>
  h3 { margin: 0 0 8px; font-size: 13.5px; color: var(--ink-2); }
  small, .note { color: var(--ink-3); font-size: 12.5px; margin: 0; }
  .note.err { color: var(--bad); }
  .row { display: flex; justify-content: space-between; gap: 14px; align-items: center; padding: 6px 0; cursor: pointer; }
  .row > span { flex: 1; min-width: 0; }
  .row small, .textrow small { display: block; margin-top: 2px; line-height: 1.45; }
  .textrow { display: grid; gap: 6px; margin-top: 10px; font-size: 14px; }
  .seg-wrap { justify-self: start; }
  .textrow .field { width: 100%; box-sizing: border-box; }
  .textrow .sub { display: block; font-size: 12px; color: var(--ink-3); }
  textarea.field { margin-top: 8px; width: 100%; box-sizing: border-box; resize: vertical; font: inherit; font-size: 13.5px; }
  .preview { margin: 8px 0 0; padding: 8px 10px; white-space: pre-wrap; font: inherit; font-size: 12.5px; color: var(--ink-2); background: var(--paper-sunk); border: 1px solid var(--rule); border-radius: 8px; }
</style>
