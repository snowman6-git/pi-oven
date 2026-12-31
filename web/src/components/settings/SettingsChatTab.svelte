<script lang="ts">
  import { app } from '../../lib/app.svelte';
  import { pinRules } from '../../lib/pinrules.svelte';
  import { settings, type ToolImages } from '../../lib/settings.svelte';
  import { t } from '../../lib/i18n.svelte';
  import Icon from '../Icon.svelte';
  import SaExample from '../SaExample.svelte';
  import SegmentedControl from '../ui/SegmentedControl.svelte';

  const saViews = ['chips', 'tray'] as const;
  const saInfos = ['tree', 'summary'] as const;
  const toolImgs: ToolImages[] = ['always', 'expanded'];

  const toolImgOpts = $derived(toolImgs.map((id) => ({ value: id, label: t(`settings.toolImg.${id}`) })));
  const saInfoOpts = $derived(saInfos.map((v) => ({ value: v, label: t(`settings.saInfo.${v}`) })));

  // Desktop notifications require a secure context + browser permission; otherwise tab title and audio alert are used.
  const canNotify = typeof Notification !== 'undefined' && window.isSecureContext;
  let notifyPerm = $state(canNotify ? Notification.permission : 'denied');
  async function toggleNotify() {
    app.toggleNotify();
    if (app.notifyOn && canNotify && Notification.permission === 'default') {
      try { notifyPerm = await Notification.requestPermission(); } catch { notifyPerm = 'denied'; }
    }
  }

  let ruleName = $state('');
  let rulePattern = $state('');
  let ruleError = $state<string | null>(null);
  function addRule() {
    ruleError = pinRules.add(ruleName, rulePattern);
    if (!ruleError) ruleName = rulePattern = '';
  }

  let extInput = $state('');
  function addExts(raw = extInput) {
    const incoming = raw.split(/[\s,;]+/).map((p) => p.trim().replace(/^\*+/, '').replace(/^\.+/, '').toLowerCase()).filter((p) => p && !p.includes('/')).map((p) => `.${p}`);
    if (!incoming.length) { extInput = ''; return; }
    const next = [...settings.liveIgnoreList];
    for (const ext of incoming) if (!next.includes(ext)) next.push(ext);
    settings.set('liveIgnoreExt', next.join(', '));
    extInput = '';
  }
  function removeExt(ext: string) {
    settings.set('liveIgnoreExt', settings.liveIgnoreList.filter((x) => x !== ext).join(', '));
  }
  function onExtKey(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (e.key === 'Enter' || e.key === ',') {
      e.preventDefault();
      addExts();
    } else if (e.key === 'Backspace' && !extInput && settings.liveIgnoreList.length) {
      removeExt(settings.liveIgnoreList[settings.liveIgnoreList.length - 1]);
    }
  }
</script>

<section>
  <h3>{t('settings.meta.title')}</h3>
  <label class="row">
    <span>{t('settings.meta.context')}</span>
    <input class="switch" type="checkbox" role="switch" checked={settings.metaContext} onchange={(e) => settings.set('metaContext', e.currentTarget.checked)} />
  </label>
  <label class="row">
    <span>{t('settings.meta.limits')}<small>{t('settings.meta.limitsHint')}</small></span>
    <input class="switch" type="checkbox" role="switch" checked={settings.metaLimits} onchange={(e) => settings.set('metaLimits', e.currentTarget.checked)} />
  </label>
  <label class="row">
    <span>{t('settings.meta.limitText')}</span>
    <input class="switch" type="checkbox" role="switch" checked={settings.metaLimitText} disabled={!settings.metaLimits} onchange={(e) => settings.set('metaLimitText', e.currentTarget.checked)} />
  </label>
</section>

<section>
  <h3>{t('settings.toolImg.title')}</h3>
  <SegmentedControl options={toolImgOpts} value={settings.toolImages} label={t('settings.toolImg.title')} onselect={(id) => settings.set('toolImages', id)} />
</section>

<section>
  <h3>{t('settings.thinkNotify')}</h3>
  <label class="row">
    <span>{t('settings.thinkingOpen')}</span>
    <input class="switch" type="checkbox" role="switch" checked={settings.thinkingOpen} onchange={(e) => settings.set('thinkingOpen', e.currentTarget.checked)} />
  </label>
  <label class="row">
    <span>{t('settings.extNotices')}<small>{t('settings.extNoticesHint')}</small></span>
    <input class="switch" type="checkbox" role="switch" checked={settings.extNotices} onchange={(e) => settings.set('extNotices', e.currentTarget.checked)} />
  </label>
  <label class="row">
    <span>{t('settings.notify')}</span>
    <input class="switch" type="checkbox" role="switch" checked={app.notifyOn} onchange={toggleNotify} />
  </label>
  {#if app.notifyOn && notifyPerm !== 'granted'}<p class="note">{canNotify ? t('settings.notifyBlocked') : t('settings.notifyInsecure')}</p>{/if}
</section>

<section>
  <h3>{t('settings.sa.title')}</h3>
  <div class="fx" role="radiogroup" aria-label={t('settings.sa.title')}>
    {#each saViews as v (v)}
      <button type="button" role="radio" aria-checked={settings.subagentView === v} class:on={settings.subagentView === v} onclick={() => settings.set('subagentView', v)}>
        <b>{t(`settings.sa.${v}.name`)}</b><small>{t(`settings.sa.${v}.hint`)}</small>
      </button>
    {/each}
  </div>
  <SaExample part="runs" />
</section>

<section>
  <h3>{t('settings.saInfo.title')}</h3>
  <SegmentedControl options={saInfoOpts} value={settings.subagentInfo} label={t('settings.saInfo.title')} onselect={(v) => settings.set('subagentInfo', v)} />
  <SaExample part="info" />
</section>

<section id="st-pins">
  <h3>{t('settings.pins.title')}</h3>
  <p class="note">{@html t('settings.pins.note')}</p>
  {#if pinRules.list.length}
    <ul class="rules">
      {#each pinRules.list as r (r.id)}
        <li>
          <label class="row"><span><b>{r.name}</b><small class="mono">{r.pattern}</small></span><input class="switch" type="checkbox" role="switch" checked={r.on} onchange={(e) => pinRules.toggle(r.id, e.currentTarget.checked)} /></label>
          <button class="btn quiet" type="button" aria-label={t('settings.pins.removeLabel', { name: r.name })} onclick={() => pinRules.remove(r.id)}>{t('settings.pins.remove')}</button>
        </li>
      {/each}
    </ul>
  {/if}
  <form class="newrule" onsubmit={(e) => { e.preventDefault(); addRule(); }}>
    <input class="field" bind:value={ruleName} placeholder={t('settings.pins.name')} maxlength="40" aria-label={t('settings.pins.nameLabel')} />
    <input class="field mono" bind:value={rulePattern} placeholder={t('settings.pins.pattern')} spellcheck="false" autocomplete="off" aria-label={t('settings.pins.regex')} />
    <button class="btn" type="submit">{t('settings.pins.add')}</button>
  </form>
  {#if ruleError}<p class="note err" role="alert">{ruleError}</p>{/if}
</section>

<section>
  <h3>{t('settings.liveWatch.title')}</h3>
  <p class="note">{t('settings.liveWatch.ignoreExtHint')}</p>
  {#if settings.liveIgnoreList.length}
    <div class="extchips" role="list" aria-label={t('settings.liveWatch.ignoreExt')}>
      {#each settings.liveIgnoreList as ext (ext)}
        <span class="extchip mono" role="listitem">
          {ext}
          <button type="button" aria-label={t('settings.liveWatch.removeLabel', { ext })} onclick={() => removeExt(ext)}><Icon name="x" size={12} /></button>
        </span>
      {/each}
    </div>
  {/if}
  <form class="extadd" onsubmit={(e) => { e.preventDefault(); addExts(); }}>
    <input class="field mono" type="text" maxlength="200" spellcheck="false" autocomplete="off"
      bind:value={extInput}
      placeholder={t('settings.liveWatch.ignoreExtPlaceholder')}
      aria-label={t('settings.liveWatch.ignoreExt')}
      onkeydown={onExtKey}
      onblur={() => { if (extInput.trim()) addExts(); }} />
    <button class="btn" type="submit">{t('settings.liveWatch.add')}</button>
  </form>
</section>

<style>
  h3 { margin: 0 0 8px; font-size: 13.5px; color: var(--ink-2); }
  small, .note { color: var(--ink-3); font-size: 12.5px; margin: 0; }
  .note.err { color: var(--bad); }
  .row { display: flex; justify-content: space-between; gap: 14px; align-items: center; padding: 6px 0; cursor: pointer; }
  .row > span { flex: 1; min-width: 0; }
  .row small { display: block; margin-top: 2px; line-height: 1.45; }
  .fx { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px; }
  .fx button { text-align: left; padding: 10px 12px; border: 1px solid var(--rule); border-radius: 10px; display: grid; gap: 2px; }
  @media (hover: hover) { .fx button:hover { border-color: var(--ink-3); } }
  .fx button.on { border-color: var(--accent); background: var(--accent-wash); }
  .rules { list-style: none; margin: 0 0 10px; padding: 0; display: grid; grid-template-columns: minmax(0, 1fr); gap: 4px; }
  .rules li { display: flex; align-items: center; gap: 8px; }
  .rules li .row { flex: 1; min-width: 0; }
  .rules li .row span { min-width: 0; overflow: hidden; }
  .rules li .btn { flex: none; }
  .rules small { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .note + .newrule, .note + .rules { margin-top: 8px; }
  .newrule { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 2fr) auto; gap: 8px; }
  .extchips { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 8px; }
  .extchip { display: inline-flex; align-items: center; gap: 4px; padding: 3px 6px 3px 9px; font-size: 12.5px; color: var(--ink); background: var(--paper); border: 1px solid var(--rule); border-radius: 7px; }
  .extchip button { display: inline-grid; place-items: center; width: 18px; height: 18px; border-radius: 4px; color: var(--ink-3); }
  @media (hover: hover) { .extchip button:hover { color: var(--ink); background: var(--paper-sunk); } }
  .extadd { display: flex; gap: 8px; margin-top: 8px; }
  .extadd .field { flex: 1; min-width: 0; }
  .extadd .btn { flex: none; white-space: nowrap; }
  @media (max-width: 720px) { .newrule { grid-template-columns: minmax(0, 1fr); } }
  @media (max-width: 520px) { .fx { grid-template-columns: 1fr; } }
</style>
