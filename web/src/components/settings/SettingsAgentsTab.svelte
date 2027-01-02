<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { api, HttpError, type AgentsMdPlacement, type AgentsMdView } from '../../lib/api';
  import { app } from '../../lib/app.svelte';
  import { t } from '../../lib/i18n.svelte';
  import { showcase } from '../../lib/showcase.svelte';
  import { S } from '../../lib/strings';
  import SegmentedControl from '../ui/SegmentedControl.svelte';

  interface DiskConflict {
    rev: string;
    content: string;
    exists: boolean;
    bytes: number;
  }

  let { dirty = $bindable(false) }: { dirty?: boolean } = $props();

  let data = $state<AgentsMdView | null>(null);
  let draft = $state('');
  let loading = $state(true);
  let saving = $state(false);
  let savingOpt = $state(false);
  let error = $state('');
  let saved = $state(false);
  let needsRestart = $state(false);
  let conflict = $state<DiskConflict | null>(null);
  let loadSeq = 0;

  const isDirty = $derived(data !== null && draft !== data.content);
  const lineCount = $derived(draft ? draft.split('\n').length : 0);
  const byteCount = $derived(new TextEncoder().encode(draft).length);

  $effect(() => {
    dirty = isDirty;
  });
  onDestroy(() => {
    dirty = false;
  });

  const posOpts = $derived([
    { value: 'start' as const, label: t('settings.agents.pos.start') },
    { value: 'default' as const, label: t('settings.agents.pos.default') },
    { value: 'end' as const, label: t('settings.agents.pos.end') },
  ]);

  function formatBytes(n: number): string {
    return n < 1024 ? `${n} B` : `${(n / 1024).toFixed(1)} KB`;
  }

  function applyView(res: AgentsMdView, keepDraft: boolean, forceDraft = false) {
    if (keepDraft && data) {
      data = {
        ...data,
        path: res.path,
        placement: res.placement,
        reinforceCwd: res.reinforceCwd,
        shadowedBy: res.shadowedBy,
      };
      return;
    }
    const sameContent = !forceDraft && data !== null && res.rev === data.rev && res.content === draft;
    data = res;
    if (!sameContent) {
      draft = res.content;
      saved = false;
      conflict = null;
    }
  }

  async function load(forceDraft = false) {
    const seq = ++loadSeq;
    const keepBefore = !forceDraft && data !== null && draft !== data.content;
    try {
      const res = await api.agentsMd();
      if (seq !== loadSeq) return;
      const keepDraft = !forceDraft && (keepBefore || (data !== null && draft !== data.content));
      applyView(res, keepDraft, forceDraft);
      error = '';
    } catch (e) {
      if (seq !== loadSeq) return;
      error = (e as Error).message;
    } finally {
      if (seq === loadSeq || data !== null) loading = false;
    }
  }

  $effect(() => {
    void app.rev.settings;
    if (!untrack(() => saving || savingOpt)) {
      void load(false);
    }
  });

  async function setPlacement(placement: AgentsMdPlacement) {
    if (!data || data.placement === placement || savingOpt || saving) return;
    savingOpt = true;
    error = '';
    try {
      const res = await api.setAgentsMd({ placement });
      ++loadSeq;
      applyView(res, data !== null && draft !== data.content);
      needsRestart = true;
    } catch (e) {
      error = (e as Error).message;
    } finally {
      savingOpt = false;
    }
  }

  async function setReinforceCwd(box: HTMLInputElement) {
    const reinforceCwd = box.checked;
    if (!data || data.reinforceCwd === reinforceCwd || savingOpt || saving) {
      if (data) box.checked = data.reinforceCwd;
      return;
    }
    savingOpt = true;
    error = '';
    try {
      const res = await api.setAgentsMd({ reinforceCwd });
      ++loadSeq;
      applyView(res, data !== null && draft !== data.content);
      needsRestart = true;
    } catch (e) {
      if (data) box.checked = data.reinforceCwd;
      error = (e as Error).message;
    } finally {
      savingOpt = false;
    }
  }

  async function saveContent() {
    if (!data || !isDirty || saving || savingOpt) return;
    saving = true;
    error = '';
    try {
      const res = await api.setAgentsMd({ content: draft, rev: data.rev });
      ++loadSeq;
      data = res;
      draft = res.content;
      conflict = null;
      saved = true;
      needsRestart = true;
    } catch (e) {
      if (e instanceof HttpError && e.status === 409 && e.body && typeof e.body.rev === 'string') {
        const diskContent = typeof e.body.content === 'string' ? e.body.content : '';
        conflict = {
          rev: e.body.rev,
          content: diskContent,
          exists: Boolean(e.body.exists),
          bytes: typeof e.body.bytes === 'number' ? e.body.bytes : new TextEncoder().encode(diskContent).length,
        };
        error = '';
      } else {
        error = (e as Error).message;
      }
    } finally {
      saving = false;
    }
  }

  function loadConflictDisk() {
    if (!data || !conflict || saving) return;
    ++loadSeq;
    data = {
      ...data,
      rev: conflict.rev,
      content: conflict.content,
      exists: conflict.exists,
      bytes: conflict.bytes,
    };
    draft = conflict.content;
    conflict = null;
    saved = false;
    error = '';
  }

  async function overwriteConflict() {
    if (!data || !conflict || saving || savingOpt) return;
    saving = true;
    error = '';
    try {
      const res = await api.setAgentsMd({ content: draft, rev: conflict.rev, overwrite: true });
      ++loadSeq;
      data = res;
      draft = res.content;
      conflict = null;
      saved = true;
      needsRestart = true;
    } catch (e) {
      error = (e as Error).message;
    } finally {
      saving = false;
    }
  }

  function revert() {
    if (!data) return;
    draft = data.content;
    conflict = null;
    saved = false;
    error = '';
  }

  function onEditorKey(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
      e.preventDefault();
      saveContent();
    }
  }

  async function restartSessions() {
    if (isDirty) {
      const ok = await app.ask({
        title: t('settings.agents.unsavedTitle'),
        body: t('settings.agents.unsavedCloseBody'),
        confirm: t('settings.agents.discardClose'),
        danger: true,
      });
      if (!ok) return;
      dirty = false;
    }
    app.settingsOpen = false;
    await app.restartIdle();
  }
</script>

<section>
  <h3>{t('settings.agents.posTitle')}</h3>
  <p class="note">{t('settings.agents.posNote')}</p>
  {#if data}
    <div class="seg-wrap">
      <SegmentedControl
        options={posOpts}
        value={data.placement}
        label={t('settings.agents.posTitle')}
        disabled={savingOpt || saving}
        onselect={setPlacement}
      />
    </div>
    <p class="note">{t(`settings.agents.pos.${data.placement}Hint`)}</p>
    <label class="row cwd-row">
      <span>{t('settings.agents.reinforceCwd')}<small>{t('settings.agents.reinforceCwdHint')}</small></span>
      <input
        class="switch"
        type="checkbox"
        role="switch"
        disabled={savingOpt || saving}
        checked={data.reinforceCwd}
        onchange={(e) => setReinforceCwd(e.currentTarget)}
      />
    </label>
  {/if}
</section>

<section>
  <div class="head">
    <h3>{t('settings.agents.title')}</h3>
    {#if data}
      <span class="meta mono">
        {data.exists || draft.length > 0
          ? t('settings.agents.stats', { size: formatBytes(byteCount), lines: lineCount })
          : t('settings.agents.missing')}
      </span>
    {/if}
  </div>
  {#if data?.path}
    <p class="path mono" data-priv="paths" title={showcase.tip('paths', data.path)}>{showcase.text(data.path)}</p>
  {/if}
  {#if data?.shadowedBy}
    <div class="blk warn notice shadow" role="status">
      <p>{t('settings.agents.shadowed')}</p>
      <p class="notice-path mono" data-priv="paths" title={showcase.tip('paths', data.shadowedBy)}>{showcase.text(data.shadowedBy)}</p>
    </div>
  {/if}
  <textarea
    class="field editor mono"
    data-priv="files"
    rows={data?.shadowedBy ? 5 : 6}
    spellcheck="false"
    disabled={loading || saving}
    bind:value={draft}
    oninput={() => (saved = false)}
    onkeydown={onEditorKey}
    placeholder={t('settings.agents.placeholder')}
    aria-label={t('settings.agents.title')}
  ></textarea>
  <div class="actions">
    <button class="btn primary" type="button" disabled={!isDirty || saving || savingOpt} onclick={saveContent}>
      {saving ? t('settings.agents.saving') : t('settings.agents.save')}
    </button>
    <button class="btn" type="button" disabled={!isDirty || saving} onclick={revert}>
      {t('settings.agents.revert')}
    </button>
    <button class="btn quiet" type="button" disabled={loading || saving} onclick={() => load(true)}>
      {t('settings.agents.reload')}
    </button>
    {#if isDirty}
      <span class="state">{t('settings.agents.unsaved')}</span>
    {:else if saved}
      <span class="state ok">{t('settings.agents.saved')}</span>
    {/if}
  </div>
  {#if conflict}
    <div class="blk warn notice conflict shake" role="alert">
      <p>{t(conflict.exists ? 'settings.agents.conflict' : 'settings.agents.conflictDeleted')}</p>
      <div class="notice-actions">
        <button class="btn" type="button" disabled={saving} onclick={loadConflictDisk}>{t('settings.agents.conflictLoad')}</button>
        <button class="btn" type="button" disabled={saving || savingOpt} onclick={overwriteConflict}>{t('settings.agents.conflictOverwrite')}</button>
      </div>
    </div>
  {/if}
  {#if needsRestart}
    <p class="note restart">
      {t('settings.agents.restart')}
      {#if app.chats.length > 0}
        <button class="btn" type="button" onclick={restartSessions}>{S.restart}</button>
      {/if}
    </p>
  {/if}
  {#if error}
    <p class="note err" role="alert">{error}</p>
  {/if}
</section>

<style>
  h3 {
    margin: 0 0 6px;
    font-size: 13.5px;
    color: var(--ink-2);
  }
  .head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 10px;
    margin-bottom: 4px;
  }
  .head h3 {
    margin: 0;
  }
  .meta {
    font-size: 12px;
    color: var(--ink-3);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .path {
    margin: 0 0 6px;
    font-size: 12px;
    color: var(--ink-3);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .note {
    color: var(--ink-3);
    font-size: 12.5px;
    line-height: 1.45;
    margin: 0;
  }
  .note.err {
    margin-top: 8px;
    color: var(--bad);
  }
  .seg-wrap {
    margin: 6px 0 5px;
  }
  .row {
    display: flex;
    justify-content: space-between;
    gap: 14px;
    align-items: center;
    padding: 4px 0;
    cursor: pointer;
  }
  .row > span {
    flex: 1;
    min-width: 0;
  }
  .row small {
    display: block;
    margin-top: 2px;
    color: var(--ink-3);
    font-size: 12.5px;
    line-height: 1.45;
  }
  .cwd-row {
    margin-top: 6px;
  }
  .notice {
    width: 100%;
    padding: 7px 10px;
    font-size: 12.5px;
    line-height: 1.45;
    white-space: normal;
    display: grid;
    gap: 3px;
  }
  .notice.shadow {
    margin: 0 0 8px;
  }
  .notice.conflict {
    margin: 8px 0 0;
  }
  .notice p {
    margin: 0;
  }
  .notice-path {
    font-size: 12px;
    color: var(--ink-2);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .notice-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 4px;
  }
  .editor {
    width: 100%;
    box-sizing: border-box;
    min-height: 104px;
    padding: 8px 12px;
    font-family: var(--font-mono);
    font-size: 12.5px;
    line-height: 1.55;
    tab-size: 2;
    resize: vertical;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
  }
  .state {
    margin-left: auto;
    font-size: 12px;
    color: var(--ink-3);
  }
  .state.ok {
    color: var(--ok);
  }
  .restart {
    margin-top: 10px;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
</style>
