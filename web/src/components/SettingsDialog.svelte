<script lang="ts">
  import AccountsSection from './AccountsSection.svelte';
  import SaExample from './SaExample.svelte';
  import { app } from '../lib/app.svelte';
  import { relativeTime } from '../lib/util';
  import { hasMaple } from '../lib/maple';
  import { pinRules } from '../lib/pinrules.svelte';
  import { PARTS, showcase } from '../lib/showcase.svelte';
  import { S } from '../lib/strings';
  import { api, auth, type AuthSession, type AutoCompactSettings, type LongMode, type PiCompaction, type ResumeSettings } from '../lib/api';
  import PresetInput from './PresetInput.svelte';
  import { tokens } from '../lib/rest';
  import { i18n, LANGS, setLang, t } from '../lib/i18n.svelte';
  import About from './About.svelte';
  import ModelLevels from './ModelLevels.svelte';
  import ModelManager from './ModelManager.svelte';
  import type { IconName } from '../lib/icons';
  import Icon from './Icon.svelte';
  import { serverUrl, settings, type FontSize, type StreamFx, type ToolImages } from '../lib/settings.svelte';

  let dlg: HTMLDialogElement;
  let panel = $state<HTMLElement>();

  // Split into two scopes: this browser (local UI) and the server (shared across devices).
  type Tab = 'theme' | 'chat' | 'showcase' | 'accounts' | 'auto' | 'models' | 'server' | 'about';
  const GROUPS: { id: 'local' | 'server'; tabs: { id: Tab; icon: IconName }[] }[] = [
    {
      id: 'local',
      tabs: [
        { id: 'theme', icon: 'light' },
        { id: 'chat', icon: 'chat' },
        { id: 'showcase', icon: 'eye' },
      ],
    },
    {
      id: 'server',
      tabs: [
        { id: 'accounts', icon: 'shield' },
        { id: 'auto', icon: 'clock' },
        { id: 'models', icon: 'code' },
        { id: 'server', icon: 'link' },
        { id: 'about', icon: 'info' },
      ],
    },
  ];
  const TABS = GROUPS.flatMap((g) => g.tabs);
  const TAB_ALIAS: Record<string, Tab> = { view: 'theme', composer: 'chat', pins: 'chat' };
  const resolveTab = (v: string | null | undefined): Tab | null => {
    if (!v) return null;
    if (TABS.some((x) => x.id === v)) return v as Tab;
    return TAB_ALIAS[v] ?? null;
  };
  const TAB_KEY = 'pi-oven.settings-tab';
  const askedRaw = app.settingsTab;
  app.settingsTab = null;
  let tab = $state<Tab>(((): Tab => {
    const asked = resolveTab(askedRaw);
    if (asked) return asked;
    try { return resolveTab(localStorage.getItem(TAB_KEY)) ?? 'theme'; } catch { return 'theme'; }
  })());
  if (askedRaw === 'pins') {
    queueMicrotask(() => document.getElementById('st-pins')?.scrollIntoView({ behavior: 'smooth', block: 'start' }));
  }

  // kept by the server, not this browser: fetched lazily only when the relevant tab is open
  let longMode = $state<LongMode | null>(null);
  let longError = $state('');
  $effect(() => { void app.rev.settings; if (tab !== 'auto') return; api.longMode().then((m) => (longMode = m)).catch((e) => (longError = (e as Error).message)); });
  let pollOn = $state<boolean | null>(null);
  $effect(() => { void app.rev.settings; if (tab !== 'accounts') return; api.limitsPoll().then((p) => (pollOn = p.enabled)).catch(() => {}); });
  async function setPoll(on: boolean) {
    try { pollOn = (await api.setLimitsPoll(on)).enabled; } catch (e) { app.flash((e as Error).message); }
  }
  let cache = $state<{ enabled: boolean; fromEnv: boolean } | null>(null);
  let cacheError = $state('');
  $effect(() => { void app.rev.settings; if (tab !== 'auto') return; api.claudeCache().then((c) => (cache = c)).catch(() => {}); });
  async function setCache(on: boolean) {
    try { cache = await api.setClaudeCache(on); cacheError = ''; } catch (e) { cacheError = (e as Error).message; }
  }
  // pi-lens add-on: shown when any open session has pi-lens
  const hasLens = $derived(!!app.current?.hasLens || app.chats.some((c) => c.hasLens));
  let lens = $state<{ inject: boolean; fromEnv: boolean } | null>(null);
  let lensError = $state('');
  let lensChanged = $state(false);
  $effect(() => { void app.rev.settings; if (tab !== 'auto' || !hasLens) return; api.lensSettings().then((l) => (lens = l)).catch(() => {}); });
  async function setLens(on: boolean) {
    try { lens = await api.setLens(on); lensError = ''; lensChanged = true; } catch (e) { lensError = (e as Error).message; }
  }
  async function restartForLens() {
    app.settingsOpen = false;
    await app.restartIdle();
  }
  // Compaction: the wait, the smallest size, the plan-nearly-used action (pi-oven's, kept by the server) and pi's own
  // keepRecentTokens (in pi's settings.json)
  let ac = $state<AutoCompactSettings | null>(null);
  let keep = $state<PiCompaction | null>(null);
  let acError = $state('');
  let customText = $state('');
  let idleStr = $state(''), minStr = $state(''), pctStr = $state(''), keepStr = $state('');
  const acSync = (a: AutoCompactSettings) => { idleStr = String(a.idleMinutes); minStr = String(a.minTokens); pctStr = String(a.limitPercent); };
  $effect(() => { void app.rev.settings; if (tab !== 'auto') return; api.autoCompact().then((a) => { ac = a; acSync(a); if (a.limitAction === 'custom') customText = a.limitPrompt; }).catch((e) => (acError = (e as Error).message)); });
  $effect(() => { void app.rev.settings; if (tab !== 'auto') return; api.piCompaction().then((k) => { keep = k; keepStr = String(k.keepRecentTokens ?? k.default); acError = ''; }).catch((e) => (acError = (e as Error).message)); });
  const whole = (s: string) => Number(s.replace(/[,\s]/g, '') || NaN);
  async function saveAc(patch: Partial<AutoCompactSettings> = {}) {
    if (!ac) return;
    const next = { ...ac, idleMinutes: whole(idleStr), minTokens: whole(minStr), limitPercent: whole(pctStr), ...patch };
    if (![next.idleMinutes, next.minTokens, next.limitPercent].every(Number.isInteger)) { acError = t('compact.badNumber'); acSync(ac); return; }
    // the prompts of the two ready-made actions are written here, in this language: the server sends what it was given
    if (next.limitAction === 'summary' || next.limitAction === 'commit') next.limitPrompt = t(next.limitAction === 'summary' ? 'compact.prompt.summary' : 'compact.prompt.commit');
    // what was typed for "your own prompt" stays while another action is picked
    else if (next.limitAction === 'custom') next.limitPrompt = (patch.limitPrompt ?? customText) || t('compact.prompt.custom');
    try { ac = await api.setAutoCompact(next); acError = ''; } catch (e) { acError = (e as Error).message; }
    if (ac) acSync(ac);
  }
  async function saveKeep() {
    const n = whole(keepStr);
    if (!Number.isInteger(n) || n < 1) { acError = t('compact.badNumber'); if (keep) keepStr = String(keep.keepRecentTokens ?? keep.default); return; }
    try { keep = await api.setPiCompaction(n); acError = ''; } catch (e) { acError = (e as Error).message; }
  }
  // $derived: the labels follow the language
  const idlePresets = $derived([{ value: 30, label: t('compact.idle.min', { n: 30 }), desc: t('compact.idle.d30') }, { value: 50, label: t('compact.idle.min', { n: 50 }), desc: t('compact.idle.d50') }, { value: 55, label: t('compact.idle.min', { n: 55 }), desc: t('compact.idle.d55') }]);
  const minPresets = $derived([{ value: 50_000, label: tokens(50_000), desc: t('compact.min.d50000') }, { value: 120_000, label: tokens(120_000), desc: t('compact.min.d120000') }, { value: 200_000, label: tokens(200_000), desc: t('compact.min.d200000') }]);
  const keepPresets = $derived([{ value: 4_000, label: tokens(4_000), desc: t('compact.keep.d4000') }, { value: 20_000, label: tokens(20_000), desc: t('compact.keep.d20000') }, { value: 40_000, label: tokens(40_000), desc: t('compact.keep.d40000') }]);
  const pctPresets = $derived([{ value: 25, label: '25%', desc: t('compact.pct.d25') }, { value: 15, label: '15%', desc: t('compact.pct.d15') }, { value: 10, label: '10%', desc: t('compact.pct.d10') }]);
  // the models pi knows, by provider (falls back to any open session if none is selected)
  const modelGroups = $derived.by(() => {
    const by = new Map<string, { id: string; name: string }[]>();
    const list = app.current?.models.length ? app.current.models : (app.chats.find((c) => c.models.length > 0)?.models ?? []);
    for (const m of list) by.set(m.provider, [...(by.get(m.provider) ?? []), { id: m.id, name: m.name ?? m.id }]);
    return [...by.entries()];
  });
  const modelKnown = $derived(!ac?.model || modelGroups.some(([p, ms]) => ms.some((m) => `${p}/${m.id}` === ac?.model)));

  let resumeSet = $state<ResumeSettings | null>(null);
  let resumeText = $state('');
  let resumeError = $state('');
  $effect(() => { void app.rev.settings; if (tab !== 'auto') return; api.resumeSettings().then((s) => {
    // a text being typed is not replaced by the one saved elsewhere
    if (!resumeSet || resumeText === resumeSet.text) resumeText = s.text;
    resumeSet = s;
  }).catch((e) => (resumeError = (e as Error).message)); });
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

  function pick(id: Tab) {
    tab = id;
    try { localStorage.setItem(TAB_KEY, id); } catch { /* private mode */ }
    panel?.scrollTo({ top: 0 });
    queueMicrotask(() => document.getElementById(`st-tab-${id}`)?.scrollIntoView({ inline: 'nearest', block: 'nearest' }));
  }
  /** Arrow keys move between tabs (Home/End to the ends), and focus follows. */
  function onTabKey(e: KeyboardEvent) {
    const i = TABS.findIndex((x) => x.id === tab);
    const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
    const next = step ? (i + step + TABS.length) % TABS.length : e.key === 'Home' ? 0 : e.key === 'End' ? TABS.length - 1 : -1;
    if (next < 0) return;
    e.preventDefault();
    pick(TABS[next].id);
    queueMicrotask(() => document.getElementById(`st-tab-${TABS[next].id}`)?.focus());
  }
  let server = $state(serverUrl.value);
  let replay = $state(0);
  let liveReplay = $state(0);

  $effect(() => {
    if (dlg && !dlg.open) dlg.showModal();
    queueMicrotask(() => document.getElementById(`st-tab-${tab}`)?.scrollIntoView({ inline: 'nearest', block: 'nearest' }));
  });

  const themes = ['dark', 'light', 'auto'] as const;
  const saViews = ['chips', 'tray'] as const;
  const saInfos = ['tree', 'summary'] as const;
  const toolImgs: ToolImages[] = ['always', 'expanded'];
  const fonts: FontSize[] = ['small', 'normal', 'large'];
  const fxs: StreamFx[] = ['bounce', 'fade', 'ember', 'none'];

  function pickFx(id: StreamFx) {
    settings.set('fx', id);
    replay++;
  }
  function pickLiveFx(id: StreamFx) {
    settings.set('liveFx', id);
    liveReplay++;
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

  // An address nothing answers on is not applied: the page would only come back to the "cannot connect" screen.
  async function saveServer() {
    const next = server.trim().replace(/\/+$/, '');
    if (next === serverUrl.value) return;
    if (next) {
      try {
        const c = new AbortController();
        const timer = setTimeout(() => c.abort(), 5000);
        await fetch(next, { mode: 'no-cors', signal: c.signal, cache: 'no-store' });
        clearTimeout(timer);
      } catch {
        app.flash(S.serverUnreachable);
        return;
      }
    }
    serverUrl.value = next;
    location.reload();
  }

  // What "notify" can actually do here: desktop notifications need a secure page and the browser's permission;
  // without them only the tab title and a tone are left, and the switch should say so.
  const canNotify = typeof Notification !== 'undefined' && window.isSecureContext;
  let notifyPerm = $state(canNotify ? Notification.permission : 'denied');
  async function toggleNotify() {
    app.toggleNotify();
    if (app.notifyOn && canNotify && Notification.permission === 'default') notifyPerm = await Notification.requestPermission();
  }

  // Devices logged in (this page's included), read again when the server says the list changed.
  let devices = $state<{ current: string | null; sessions: AuthSession[] } | null>(null);
  let devicesError = $state(false);
  $effect(() => {
    void app.rev.auth;
    if (tab !== 'server' || !auth.token) return;
    api.authSessions().then((d) => { devices = d; devicesError = false; }, () => (devicesError = true));
  });
  async function revoke(d: AuthSession) {
    const self = d.id === devices?.current;
    const ok = await app.ask({ title: t('settings.devices.revokeAsk', { name: showcase.text(d.device) }), body: self ? t('settings.devices.revokeSelf') : t('settings.devices.revokeBody'), confirm: t('settings.devices.revoke'), danger: true });
    if (!ok) return;
    try { await api.revokeSession(d.id); } catch { app.flash(t('settings.devices.failed')); return; }
    if (self) { auth.token = null; location.reload(); }
  }

  // Only the app has another way to pick a server: its first screen. There the field below would be a second one.
  const back = (window as unknown as { __piOvenBack?: () => void }).__piOvenBack;
  async function signOut() {
    const ok = await app.ask({ title: t('settings.server.signOutAsk'), body: t('settings.server.signOutBody'), confirm: t('settings.server.signOut'), danger: true });
    if (!ok) return;
    await api.logout().catch(() => {}); // the server forgets this session; the saved token goes either way
    auth.token = null;
    location.reload();
  }
</script>

<dialog bind:this={dlg} onclose={() => (app.settingsOpen = false)} aria-labelledby="st-title">
  <div class="box">
    <header>
      <h2 id="st-title">{t('settings.title')}</h2>
      <button class="btn quiet" type="button" onclick={() => dlg.close()}>{S.close}</button>
    </header>

    <div class="tabs" role="tablist" aria-label={t('settings.tabsLabel')} aria-orientation={app.narrow ? 'horizontal' : 'vertical'}>
      {#each GROUPS as g (g.id)}
        <span class="tgroup" aria-hidden="true">{t(`settings.group.${g.id}`)}</span>
        {#each g.tabs as tb (tb.id)}
          <button type="button" role="tab" id="st-tab-{tb.id}" aria-controls="st-panel" aria-selected={tab === tb.id} tabindex={tab === tb.id ? 0 : -1}
            class:on={tab === tb.id} onclick={() => pick(tb.id)} onkeydown={onTabKey}>
            <Icon name={tb.icon} size={16} />{t(`settings.tab.${tb.id}`)}
          </button>
        {/each}
      {/each}
    </div>

    <div class="panel" id="st-panel" role="tabpanel" aria-labelledby="st-tab-{tab}" bind:this={panel}>
      {#if tab === 'theme'}
      <section>
        <h3>{t('settings.language')}</h3>
        <div class="seg" role="radiogroup" aria-label={t('settings.language')}>
          {#each LANGS as l (l.code)}
            <button type="button" role="radio" lang={l.code} aria-checked={i18n.lang === l.code} class:on={i18n.lang === l.code} onclick={() => setLang(l.code)}>{l.name}</button>
          {/each}
        </div>
        <p class="note">{t('settings.languageHint')}</p>
      </section>
      <section>
        <h3>{S.theme}</h3>
        <div class="seg" role="radiogroup" aria-label={S.theme}>
          {#each themes as id}
            <button type="button" role="radio" aria-checked={app.theme === id} class:on={app.theme === id} onclick={() => app.setTheme(id)}>{t(`settings.theme.${id}`)}</button>
          {/each}
        </div>
      </section>
      <section>
        <h3>{t('settings.font.title')}</h3>
        <div class="seg" role="radiogroup" aria-label={t('settings.font.title')}>
          {#if hasMaple}<button type="button" role="radio" aria-checked={settings.family === 'maple'} class:on={settings.family === 'maple'} onclick={() => settings.set('family', 'maple')} style="font-family: 'NxMaple', var(--font-ui)">{t('settings.font.maple')}</button>{/if}
          <button type="button" role="radio" aria-checked={settings.family === 'system'} class:on={settings.family === 'system'} onclick={() => settings.set('family', 'system')} style="font-family: system-ui, -apple-system, 'Noto Sans KR', sans-serif">{t('settings.font.system')}</button>
        </div>
      </section>
      <section>
        <h3>{t('settings.font.size')}</h3>
        <div class="seg" role="radiogroup" aria-label={t('settings.font.size')}>
          {#each fonts as id}
            <button type="button" role="radio" aria-checked={settings.font === id} class:on={settings.font === id} onclick={() => settings.set('font', id)}>{t(`settings.font.${id}`)}</button>
          {/each}
        </div>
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
      {:else if tab === 'chat'}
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
        <div class="seg" role="radiogroup" aria-label={t('settings.toolImg.title')}>
          {#each toolImgs as id}
            <button type="button" role="radio" aria-checked={settings.toolImages === id} class:on={settings.toolImages === id} onclick={() => settings.set('toolImages', id)}>{t(`settings.toolImg.${id}`)}</button>
          {/each}
        </div>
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
        <div class="seg" role="radiogroup" aria-label={t('settings.saInfo.title')}>
          {#each saInfos as v (v)}
            <button type="button" role="radio" aria-checked={settings.subagentInfo === v} class:on={settings.subagentInfo === v} onclick={() => settings.set('subagentInfo', v)}>{t(`settings.saInfo.${v}`)}</button>
          {/each}
        </div>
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
      {:else if tab === 'auto'}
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
            <div class="seg" role="radiogroup" aria-label={t('compact.mode.name')}>
              {#each (['default', 'last_page'] as const) as m (m)}
                <button type="button" role="radio" aria-checked={ac.mode === m} class:on={ac.mode === m} onclick={() => saveAc({ mode: m })}>{t(m === 'last_page' ? 'compact.mode.lastPage' : 'compact.mode.default')}</button>
              {/each}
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
            <select class="field" value={ac.limitAction} onchange={(e) => saveAc({ limitAction: e.currentTarget.value as AutoCompactSettings['limitAction'], })}>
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
      {:else if tab === 'accounts'}
      <AccountsSection />
      <section>
        <h3>{t('limits.pollSection')}</h3>
        {#if pollOn != null}
          <label class="row">
            <span>{t('limits.pollName')}<small>{t('limits.pollHint')}</small></span>
            <input class="switch" type="checkbox" role="switch" checked={pollOn} onchange={(e) => setPoll(e.currentTarget.checked)} />
          </label>
        {/if}
      </section>
      <section>
        <h3>{t('settings.accts.title')}</h3>
        <label class="row">
          <span>{t('settings.accts.hide')}<small>{t('settings.accts.hideHint')}</small></span>
          <input class="switch" type="checkbox" role="switch" checked={settings.hideDupAccounts} onchange={(e) => settings.set('hideDupAccounts', e.currentTarget.checked)} />
        </label>
      </section>
      {:else if tab === 'models'}
      <section>
        <h3>{t('settings.models.title')}</h3>
        <p class="note">{t('settings.models.note')}</p>
        <ModelManager chat={app.current} />
      </section>
      <section>
        <h3>{t('settings.models.levelsTitle')}</h3>
        <p class="note">{t('settings.models.levelsNote')}</p>
        <ModelLevels chat={app.current} />
      </section>
      {:else if tab === 'showcase'}
      <section>
        <h3>{t('settings.showcase.title')}</h3>
        <p class="note">{t('settings.showcase.note')}</p>
        <label class="row">
          <span><b>{t('settings.showcase.on')}</b></span>
          <input class="switch" type="checkbox" role="switch" checked={showcase.on} onchange={(e) => showcase.setOn(e.currentTarget.checked)} />
        </label>
        <div class="seg" role="radiogroup" aria-label={t('settings.showcase.style')} class:off={!showcase.on}>
          <button type="button" role="radio" aria-checked={showcase.style === 'example'} class:on={showcase.style === 'example'} disabled={!showcase.on} onclick={() => showcase.setStyle('example')}>{t('settings.showcase.example')}</button>
          <button type="button" role="radio" aria-checked={showcase.style === 'blur'} class:on={showcase.style === 'blur'} disabled={!showcase.on} onclick={() => showcase.setStyle('blur')}>{t('settings.showcase.blur')}</button>
        </div>
        <div class="subs" class:off={!showcase.on} role="group" aria-label={t('settings.showcase.parts')}>
          {#each PARTS as p (p.id)}
            <label class="row sub">
              <span>{t(`showcase.${p.id}.label`)}<small>{t(`showcase.${p.id}.hint`)}</small></span>
              <input class="switch" type="checkbox" role="switch" checked={showcase.parts[p.id]} disabled={!showcase.on} onchange={(e) => showcase.set(p.id, e.currentTarget.checked)} />
            </label>
          {/each}
        </div>
      </section>
      {:else if tab === 'server'}
      <section>
        <h3>{t('settings.server.current')}</h3>
        <p class="cur"><span class="mono" data-priv="hosts">{showcase.text(serverUrl.value || location.origin)}</span>
          <small>{serverUrl.value ? '' : t('settings.server.thisPage')}{auth.token ? `${serverUrl.value ? '' : ' · '}${t('settings.server.signedIn')}` : ''}</small></p>
        {#if auth.token}<button class="btn" type="button" onclick={signOut}>{t('settings.server.signOut')}</button>{/if}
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
      {:else if tab === 'about'}
      <About />
      {/if}
    </div>
  </div>
</dialog>

<style>
  dialog {
    border: 1px solid var(--rule);
    border-radius: 14px;
    background: var(--raised);
    color: var(--ink);
    padding: 0;
    width: min(760px, calc(100vw - 24px));
    height: min(640px, calc(100dvh - 24px));
    max-height: none;
    box-shadow: var(--shadow);
    overflow: hidden;
  }
  dialog::backdrop {
    background: var(--scrim);
  }
  .box {
    height: 100%;
    display: grid;
    grid-template-columns: 172px minmax(0, 1fr);
    grid-template-rows: auto minmax(0, 1fr);
    grid-template-areas: 'head head' 'tabs panel';
  }
  header {
    grid-area: head;
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 14px 16px 12px 22px;
    border-bottom: 1px solid var(--rule);
  }
  .tabs {
    grid-area: tabs;
    display: grid;
    align-content: start;
    gap: 2px;
    padding: 12px 10px;
    border-right: 1px solid var(--rule);
    background: var(--paper-sunk);
    overflow-y: auto;
    scrollbar-width: none;
  }
  .tabs::-webkit-scrollbar {
    display: none;
  }
  .tgroup {
    padding: 10px 10px 4px;
    font-size: 11px;
    font-weight: 650;
    color: var(--ink-3);
    letter-spacing: 0.02em;
  }
  .tgroup:first-child {
    padding-top: 2px;
  }
  .tabs button {
    display: flex;
    align-items: center;
    gap: 10px;
    height: 36px;
    padding: 0 10px;
    border-radius: 8px;
    color: var(--ink-2);
    font-weight: 540;
    text-align: left;
  }
  .tabs button.on {
    background: var(--raised);
    color: var(--ink);
    box-shadow: inset 0 0 0 1px var(--rule);
  }
  .tabs button.on :global(svg) {
    color: var(--accent);
  }
  @media (hover: hover) {
    .tabs button:not(.on):hover {
      color: var(--ink);
      background: color-mix(in srgb, var(--raised) 60%, transparent);
    }
  }
  .panel {
    grid-area: panel;
    overflow-y: auto;
    padding: 20px 24px 26px;
    display: grid;
    align-content: start;
    grid-template-columns: minmax(0, 1fr);
    gap: 26px;
  }
  h2 {
    margin: 0;
    font-size: 20px;
    letter-spacing: -0.02em;
  }
  h3 {
    margin: 0 0 8px;
    font-size: 13.5px;
    color: var(--ink-2);
  }
  .seg {
    display: inline-flex;
    border: 1px solid var(--rule);
    border-radius: 10px;
    padding: 3px;
    gap: 2px;
    background: var(--paper);
  }
  .seg button {
    padding: 5px 16px;
    border-radius: 7px;
    font-weight: 540;
    color: var(--ink-2);
  }
  .seg button.on {
    background: var(--accent);
    color: var(--accent-ink);
  }
  .fx {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
  }
  .fx button {
    text-align: left;
    padding: 10px 12px;
    border: 1px solid var(--rule);
    border-radius: 10px;
    display: grid;
    gap: 2px;
  }
  @media (hover: hover) {
    .fx button:hover {
      border-color: var(--ink-3);
    }
  }

  .fx button.on {
    border-color: var(--accent);
    background: var(--accent-wash);
  }
  .rules { list-style: none; margin: 0 0 10px; padding: 0; display: grid; grid-template-columns: minmax(0, 1fr); gap: 4px; }
  .rules li { display: flex; align-items: center; gap: 8px; }
  .rules li .row { flex: 1; min-width: 0; }
  .rules li .row span { min-width: 0; overflow: hidden; }
  .rules li .btn { flex: none; }
  .rules small { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .note + .btn, .note + .newrule, .note + .rules { margin-top: 8px; }
  .newrule { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 2fr) auto; gap: 8px; }
  .note.err { color: var(--bad); }
  @media (max-width: 720px) { .newrule { grid-template-columns: minmax(0, 1fr); } }
  small,
  .note {
    color: var(--ink-3);
    font-size: 12.5px;
    margin: 0;
  }
  .row small,
  .textrow small,
  .cur small {
    display: block;
    margin-top: 2px;
    line-height: 1.45;
  }
  .sample {
    margin: 12px 0 0;
    padding: 12px 14px;
    border-radius: 10px;
    background: var(--paper);
    border: 1px solid var(--rule);
    min-height: 3em;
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
  .cur {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 10px;
    margin: 0;
    font-size: 14px;
    overflow-wrap: anywhere;
  }
  .cur small {
    color: var(--ink-3);
    font-size: 12px;
  }
  .devs { list-style: none; margin: 8px 0 0; padding: 0; display: grid; gap: 6px; }
  .devs li { display: flex; align-items: center; gap: 10px; padding: 8px 10px; border: 1px solid var(--rule); border-radius: 10px; }
  .who { flex: 1; min-width: 0; display: grid; gap: 2px; }
  .who b { font-size: 14px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .who small { color: var(--ink-3); font-size: 12px; }
  .devs .btn { flex: none; white-space: nowrap; }
  .srv {
    display: flex;
    gap: 8px;
    margin-top: 8px;
  }
  .srv .btn {
    flex: none;
    white-space: nowrap;
  }
  @media (max-width: 720px) {
    dialog {
      width: 100%;
      max-width: none;
      height: 100dvh;
      max-height: none;
      margin: 0;
      border: 0;
      border-radius: 0;
      box-shadow: none;
    }
    .box {
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: auto auto minmax(0, 1fr);
      grid-template-areas: 'head' 'tabs' 'panel';
    }
    header {
      padding: calc(12px + env(safe-area-inset-top)) 12px 10px 16px;
    }
    .tabs {
      display: flex;
      overflow-x: auto;
      overflow-y: hidden;
      gap: 4px;
      padding: 8px 12px;
      border-right: 0;
      border-bottom: 1px solid var(--rule);
    }
    .tgroup {
      display: none;
    }
    .tabs button {
      flex: none;
      justify-content: center;
      gap: 6px;
      height: 34px;
      padding: 0 11px;
      font-size: 13.5px;
      white-space: nowrap;
    }
    .panel {
      padding: 18px 16px calc(24px + env(safe-area-inset-bottom));
    }
  }
  @media (max-width: 520px) {
    .fx {
      grid-template-columns: 1fr;
    }
  }
  .subs {
    display: grid;
    gap: 2px;
    margin: 2px 0 0 26px;
    padding-left: 12px;
    border-left: 1px solid var(--rule);
  }
  .seg.off {
    opacity: 0.5;
  }
  .subs.off {
    opacity: 0.55;
  }
  .row.sub {
    align-items: flex-start;
  }
  .row.sub small {
    display: block;
    margin-top: 1px;
    font-size: 12px;
    line-height: 1.45;
    color: var(--ink-3);
  }
  .textrow {
    display: grid;
    gap: 6px;
    margin-top: 10px;
    font-size: 14px;
  }
  .textrow .seg {
    justify-self: start;
  }
  .textrow .field {
    width: 100%;
    box-sizing: border-box;
  }
  .extchips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 8px;
  }
  .extchip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 3px 6px 3px 9px;
    font-size: 12.5px;
    color: var(--ink);
    background: var(--paper);
    border: 1px solid var(--rule);
    border-radius: 7px;
  }
  .extchip button {
    display: inline-grid;
    place-items: center;
    width: 18px;
    height: 18px;
    border-radius: 4px;
    color: var(--ink-3);
  }
  @media (hover: hover) {
    .extchip button:hover {
      color: var(--ink);
      background: var(--paper-sunk);
    }
  }
  .extadd {
    display: flex;
    gap: 8px;
    margin-top: 8px;
  }
  .extadd .field {
    flex: 1;
    min-width: 0;
  }
  .extadd .btn {
    flex: none;
    white-space: nowrap;
  }
  .textrow .sub {
    display: block;
    font-size: 12px;
    color: var(--ink-3);
  }
  select.field { padding: 6px 10px; font: inherit; font-size: 14px; text-overflow: ellipsis; background: var(--paper); border: 1px solid var(--rule); border-radius: 8px; }
  textarea.field { margin-top: 8px; width: 100%; box-sizing: border-box; resize: vertical; font: inherit; font-size: 13.5px; }
  .preview {
    margin: 8px 0 0;
    padding: 8px 10px;
    white-space: pre-wrap;
    font: inherit;
    font-size: 12.5px;
    color: var(--ink-2);
    background: var(--paper-sunk);
    border: 1px solid var(--rule);
    border-radius: 8px;
  }
</style>
