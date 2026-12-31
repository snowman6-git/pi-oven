<script lang="ts">
  import { t } from '../lib/i18n.svelte';
  import { locale } from '../lib/i18n';
  import WaitBubble from './WaitBubble.svelte';
  import type { Block, Chat, Item, ToolBlock } from '../lib/chat.svelte';
  import { app } from '../lib/app.svelte';
  import { showcase } from '../lib/showcase.svelte';
  import { contextMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { S } from '../lib/strings';
  import { messageKey } from '../lib/pins.svelte';
  import { formatMs, formatRate, type Speed } from '../lib/speed';
  import { clock, compactNumber } from '../lib/util';
  import Icon from './Icon.svelte';
  import Markdown from './Markdown.svelte';
  import ToolRow from './ToolRow.svelte';
  import Thinking from './Thinking.svelte';
  import TurnNotice from './TurnNotice.svelte';
  import { batonText } from '../lib/baton';
  import { restText } from '../lib/rest';
  import BatonLine from './BatonLine.svelte';
  import RestLine from './RestLine.svelte';

  let { item, chat, userIndex, turn }: { item: Item; chat: Chat; userIndex: number; turn: { user: number; end: boolean; hasImages?: boolean } } = $props();

  type Group =
    | { key: string; kind: 'text'; text: string; last: boolean }
    | { key: string; kind: 'thinking'; text: string; redacted?: boolean; last: boolean }
    | { key: string; kind: 'tools'; tools: ToolBlock[] };

  const groups = $derived.by<Group[]>(() => {
    if (item.kind !== 'assistant') return [];
    const out: Group[] = [];
    item.blocks.forEach((b: Block | undefined, i) => {
      if (!b) return;
      const last = i === item.blocks.length - 1;
      if (b.type === 'tool') {
        const prev = out[out.length - 1];
        if (prev?.kind === 'tools') prev.tools.push(b);
        else out.push({ key: `tools:${b.id}`, kind: 'tools', tools: [b] });
      } else if (b.type === 'text') {
        if (b.text) out.push({ key: `text:${i}`, kind: 'text', text: b.text, last });
      } else out.push({ key: `think:${i}`, kind: 'thinking', text: b.text, redacted: b.redacted, last });
    });
    return out;
  });

  function turnItems(e: { target: EventTarget | null }): MenuItem[] {
    const el = e.target instanceof Element ? e.target : null;
    const out: MenuItem[] = [];

    const sel = getSelection();
    const picked = sel?.toString().trim() ?? '';
    if (picked && el?.closest('article')?.contains(sel!.anchorNode)) out.push({ label: t('turn.copySelection'), icon: 'copy', run: () => app.copy(picked) });

    const link = el?.closest('a');
    if (link) {
      out.push({ label: t('turn.copyLink'), icon: 'link', run: () => app.copy(link.href) });
      out.push({ label: t('turn.openLink'), icon: 'external', run: () => window.open(link.href, '_blank', 'noopener') });
    }
    const code = el?.closest('.code')?.querySelector('code')?.textContent;
    if (code) out.push({ label: t('turn.copyCode'), icon: 'code', run: () => app.copy(code) });
    if (out.length) out.push('sep');

    if (item.kind === 'user') {
      out.push({ label: t('turn.copyMessage'), icon: 'copy', run: () => app.copy(item.kind === 'user' ? item.text : '') });
      out.push({ label: pinned ? t('turn.unpin') : t('turn.pin'), icon: 'pin', run: togglePin });
      out.push({ label: t('turn.toComposer'), icon: 'reply', run: () => (chat.prefill = { text: item.kind === 'user' ? item.text : '', n: Date.now() }) });
      if (userIndex >= 0) {
        out.push({ label: S.fork, icon: 'fork', disabled: chat.running, run: () => chat.fork(userIndex) });
        out.push({ label: t('turn.regenFrom'), icon: 'refresh', disabled: chat.running || hasImages, run: () => void regenerate(userIndex) });
        out.push('sep');
        out.push({ label: t('turn.rewind'), icon: 'trash', danger: true, disabled: chat.running, run: () => void rewind(userIndex) });
      }
    } else if (item.kind === 'assistant') {
      const text = item.blocks.flatMap((b) => (b?.type === 'text' ? [b.text] : [])).join('\n\n');
      out.push({ label: t('turn.copyAnswer'), icon: 'copy', disabled: !text, run: () => app.copy(text) });
      if (showBar) out.push({ label: pinned ? t('turn.unpin') : t('turn.pin'), icon: 'pin', disabled: !text, run: togglePin });
      if (turn.user >= 0) out.push({ label: t('turn.regen'), icon: 'refresh', disabled: chat.running || item.live || !!turn.hasImages, run: () => void regenerate(turn.user) });
    } else if (item.kind === 'task') {
      const task = item;
      out.push({ label: t('turn.viewOutput'), icon: 'terminal', run: () => { chat.bgFocus = task.id; chat.bgOpen = true; } });
      out.push({ label: t('turn.copyCommand'), icon: 'copy', disabled: !task.command, run: () => app.copy(task.command) });
    } else if (item.kind === 'bash') {
      out.push({ label: t('turn.copyCommand'), icon: 'terminal', run: () => app.copy(item.kind === 'bash' ? item.command : '') });
      out.push({ label: t('turn.copyOutput'), icon: 'copy', disabled: !item.output, run: () => app.copy(item.kind === 'bash' ? item.output : '') });
    } else {
      out.push({ label: S.copy, icon: 'copy', run: () => app.copy(item.kind === 'summary' || item.kind === 'notice' ? item.text : item.kind === 'subagent' ? item.notice.text : item.kind === 'baton' ? batonText(item.note) : item.kind === 'rest' ? restText(item.note) : '') });
    }
    return out;
  }

  // ── actions under a block ───────────────────────────────────────────────
  const userText = $derived(item.kind === 'user' ? item.text : '');
  const answerText = $derived(item.kind === 'assistant' ? item.blocks.flatMap((b) => (b?.type === 'text' ? [b.text] : [])).join('\n\n') : '');
  const userItem = $derived(item.kind === 'user' ? item : null);
  const hasImages = $derived(userItem ? userItem.images.length > 0 : false);

  /** Go back to before this message, and carry on from there in a new session; the old one stays. */
  async function rewind(idx: number) {
    const ok = await app.ask({
      title: t('turn.rewindAsk'),
      body: t('turn.rewindBody'),
      confirm: t('turn.rewindConfirm'),
      danger: true,
    });
    if (ok) await chat.fork(idx, 'rewind');
  }

  const regenerate = (idx: number) => chat.fork(idx, 'regenerate');

  /** Whether this block has its actions underneath (they take a row of their own, so nothing overlaps). */
  const showBar = $derived(
    (item.kind === 'user' && userIndex >= 0) ||
      (item.kind === 'assistant' && turn.end && !item.live && turn.user >= 0 && (answerText !== '' || !!item.error)),
  );

  /** The text a pin of this block would hold, and whether it is pinned now. */
  const pinText = $derived(item.kind === 'user' ? item.text : item.kind === 'assistant' ? answerText : '');
  const pinRole = $derived<'user' | 'assistant'>(item.kind === 'user' ? 'user' : 'assistant');
  const mkey = $derived(showBar && pinText ? messageKey(pinRole, pinText, item.ts) : '');
  const pinned = $derived(!!mkey && chat.pins.hasMessage(mkey));
  function togglePin() {
    if (!pinText) return;
    app.flash(chat.pins.toggleMessage(pinRole, pinText, item.ts) ? t('turn.pinned') : t('turn.unpinned'));
  }

  // How fast the answer is coming, measured as it streams (an estimate is marked with a ~).
  const liveSpeed = $derived.by<Speed | null>(() => {
    if (item.kind !== 'assistant' || !item.live || !item.speed || item.speed.ttft === undefined) return null;
    return item.speed;
  });
  const speedText = (s: Speed | undefined, ttft = true) =>
    s && s.tps !== undefined ? `${s.est ? '~' : ''}${formatRate(s.tps)} tok/s${ttft && s.ttft !== undefined ? ` · TTFT ${formatMs(s.ttft)}` : ''}` : s?.ttft !== undefined && ttft ? `TTFT ${formatMs(s.ttft)}` : '';

  const waiting = $derived(item.kind === 'assistant' && item.live && item.blocks.length === 0);
  /** Keep content-visibility: visible while a notice turn is waiting for an orb flight to land so getBoundingClientRect() never collapses to 0. */
  const holding = $derived(
    (item.kind === 'task' && chat.bgHandoffHold.includes(item.id)) ||
      (item.kind === 'subagent' && chat.sa.hold.includes(item.key)),
  );
  /** Record local mount time once so clock skew between server and browser does not distort shake freshness. */
  const mountedAt = Date.now();
  const fresh = (ts?: number | null) => {
    if (!ts) return false;
    const now = Date.now();
    return Math.abs(now - ts) < 4000 && now - mountedAt < 4000;
  };
</script>

<article class="turn {item.kind}" class:has-bar={showBar} class:holding data-msg={mkey || undefined} use:contextMenu={turnItems}>
  <div class="margin">
    <time>{clock(item.ts)}</time>
    {#if item.kind === 'assistant' && item.usage && item.usage.output > 0}
      <span class="tok" title={t('turn.tokens', { out: item.usage.output.toLocaleString(locale()), in: item.usage.input.toLocaleString(locale()) })}>{compactNumber(item.usage.output)}</span>
    {/if}
  </div>

  <div class="body">
    {#if item.kind === 'user'}
      <div class="said">
        {#if item.skills.length}
          <div class="skills" data-priv="paths">{#each item.skills as s}<span>{s}</span>{/each}</div>
        {/if}
        {#if item.text}<div class="text" data-priv="chat">{showcase.text(item.text)}</div>{/if}
        {#if item.images.length}
          <div class="thumbs" data-priv="chat">
            {#each item.images as img, n}<button type="button" aria-label={t('viewer.open')} onclick={() => app.view(item.images, n)}><img alt="" src={`data:${img.mimeType};base64,${img.data}`} /></button>{/each}
          </div>
        {/if}
      </div>
      {#if userIndex >= 0}
        <div class="acts" role="group" aria-label={t('turn.msgActions')}>
          <div class="bar">
            <button type="button" title={t('turn.copyMessage')} aria-label={t('turn.copyMessage')} onclick={() => app.copy(userText)}><Icon name="copy" size={15} /></button>
            <button type="button" title={t('turn.toComposer')} aria-label={t('turn.toComposer')} onclick={() => (chat.prefill = { text: userText, n: Date.now() })}><Icon name="reply" size={15} /></button>
            <button type="button" title={S.fork} aria-label={S.fork} disabled={chat.running} onclick={() => chat.fork(userIndex)}><Icon name="fork" size={15} /></button>
            <button type="button" title={pinned ? t('turn.unpin') : t('turn.pin')} aria-label={pinned ? t('turn.unpin') : t('turn.pin')} aria-pressed={pinned} class="pin" onclick={togglePin}><Icon name="pin" size={15} /></button>
            <button type="button" title={hasImages ? t('turn.noRegenImages') : t('turn.regenFrom')} aria-label={t('turn.regenFrom')} disabled={chat.running || hasImages} onclick={() => regenerate(userIndex)}><Icon name="refresh" size={15} /></button>
            <button class="danger" type="button" title={t('turn.rewind')} aria-label={t('turn.rewind')} disabled={chat.running} onclick={() => rewind(userIndex)}><Icon name="trash" size={15} /></button>
            {#if item.ts}<time class="when">{clock(item.ts)}</time>{/if}
          </div>
        </div>
      {/if}
    {:else if item.kind === 'assistant'}
      {#each groups as g (g.key)}
        {#if g.kind === 'text'}
          <div data-priv="chat"><Markdown source={showcase.text(g.text)} streaming={item.live && g.last} /></div>
        {:else if g.kind === 'thinking'}
          <div data-priv="chat"><Thinking text={g.text} redacted={g.redacted} live={item.live && g.last} /></div>
        {:else}
          <div class="ledger">
            {#each g.tools as t (t.id)}<ToolRow tool={t} flight={chat.flight} />{/each}
          </div>
        {/if}
      {/each}
      {#if waiting}<WaitBubble {chat} />{/if}
      {#if liveSpeed}<div class="speed mono" aria-hidden="true">{speedText(liveSpeed)}</div>{/if}
      {#if item.error}<p class="blk error" data-priv="chat" class:shake={fresh(item.errorAt)}>{showcase.text(item.error)}</p>{/if}
      {#if item.stop === 'aborted'}<p class="faint">{S.aborted}</p>{/if}
      {#if showBar}
        <div class="acts" role="group" aria-label={t('turn.answerActions')}>
          <div class="bar">
            <button type="button" title={t('turn.copyAnswer')} aria-label={t('turn.copyAnswer')} disabled={!answerText} onclick={() => app.copy(answerText)}><Icon name="copy" size={15} /></button>
            <button type="button" title={turn.hasImages ? t('turn.noRegenImages') : t('turn.regen')} aria-label={t('turn.regen')} disabled={chat.running || !!turn.hasImages} onclick={() => regenerate(turn.user)}><Icon name="refresh" size={15} /></button>
            <button type="button" title={pinned ? t('turn.unpin') : t('turn.pin')} aria-label={pinned ? t('turn.unpin') : t('turn.pin')} aria-pressed={pinned} class="pin" disabled={!answerText} onclick={togglePin}><Icon name="pin" size={15} /></button>
            {#if item.ts}<time class="when">{clock(item.ts)}{#if item.usage && item.usage.output > 0} · {compactNumber(item.usage.output)}{/if}{#if speedText(item.speed)} · {speedText(item.speed)}{/if}</time>{/if}
          </div>
        </div>
      {/if}
    {:else if item.kind === 'bash'}
      <div class="ledger">
        <div class="bashrow">
          <span class="mono" data-priv="files"><span class="prompt">$ </span>{showcase.text(item.command)}</span>
          {#if item.exitCode != null && item.exitCode !== 0}<span class="exit">{t('turn.exit', { n: item.exitCode })}</span>{/if}
        </div>
        {#if item.output}<pre class="mono bashout" data-priv="files">{showcase.text(item.output)}</pre>{/if}
      </div>
    {:else if item.kind === 'task' || item.kind === 'subagent'}
      <TurnNotice {item} {chat} />
    {:else if item.kind === 'summary'}
      <details class="sum">
        <summary>{item.label}</summary>
        <p data-priv="chat">{showcase.text(item.text)}</p>
      </details>
    {:else if item.kind === 'rest'}
      <RestLine note={item.note} />
    {:else if item.kind === 'baton'}
      <BatonLine note={item.note} fresh={fresh(item.ts)} models={chat.models} />
    {:else}
      {#if item.level === 'info'}<p class="notice" data-priv="chat">{showcase.text(item.text)}</p>
      {:else}<p class="blk {item.level}" data-priv="chat" class:shake={fresh(item.ts)}>{showcase.text(item.text)}</p>{/if}
    {/if}
  </div>
</article>

<style>
  /* The text runs the full width of the message box. The time and token count do not take a column out of it:
     they hang in the space to its left when the window has that space, and move into the hover bar when not. */
  .turn {
    position: relative;
    padding: 14px 0;
    /* A long session draws hundreds of turns; those far out of view skip layout and paint until scrolled to
       (the size they had is remembered, so the scrollbar does not jump once they have been seen). */
    content-visibility: auto;
    contain-intrinsic-size: auto 160px;
  }
  /* the newest one and any turn holding a notice for an orb flight are always fully laid out */
  .turn:last-of-type,
  .turn.holding {
    content-visibility: visible;
  }
  .margin {
    display: none;
    position: absolute;
    right: calc(100% + 18px);
    top: 16px;
    width: 56px;
    text-align: right;
    font-size: 12px;
    line-height: 1.6;
    color: var(--ink-3);
    align-content: start;
  }
  .when {
    align-self: center;
    margin-left: 8px;
    font-size: 11.5px;
    color: var(--ink-3);
    white-space: nowrap;
  }
  @container chat (min-width: 960px) {
    .margin { display: grid; }
    .when { display: none; }
  }
  .tok {
    opacity: 0.75;
  }
  .body {
    min-width: 0;
  }
  .user .said {
    position: relative;
    border-left: 2px solid var(--accent);
    padding: 1px 0 1px 16px;
  }
  .text {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-weight: 520;
  }
  .skills {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
    margin-bottom: 6px;
  }
  .skills span {
    font-size: 12px;
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--accent-wash);
    color: var(--accent);
  }
  .thumbs {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    margin-top: 8px;
  }
  .thumbs img {
    max-height: 140px;
    border-radius: 6px;
    border: 1px solid var(--rule);
  }
  /* Actions sit just under the block, in a row of their own so they never touch what comes next. Icons only. */
  .speed {
    margin-top: 6px;
    font-size: 12px;
    color: var(--ink-3);
    font-variant-numeric: tabular-nums;
  }
  .turn.has-bar {
    padding-bottom: 0;
  }
  .acts {
    position: relative;
    height: 30px;
  }
  .bar {
    position: absolute;
    top: 4px;
    left: 14px;
    align-items: center;
    z-index: var(--z-sticky);
    display: flex;
    gap: 1px;
    opacity: 0;
    pointer-events: none;
    transition: opacity 0.12s;
  }
  .assistant .bar {
    left: -6px;
  }
  .bar button {
    width: 28px;
    height: 26px;
    display: inline-grid;
    place-items: center;
    border-radius: 7px;
    color: var(--ink-3);
  }
  .bar button.pin[aria-pressed='true'] {
    color: var(--accent);
  }
  .bar button.danger:not(:disabled) {
    color: color-mix(in srgb, var(--bad) 75%, var(--ink-3));
  }
  .bar button:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .bar:focus-within {
    opacity: 1;
    pointer-events: auto;
  }
  @media (hover: hover) {
    .turn:hover .bar {
      opacity: 1;
      pointer-events: auto;
    }
    .bar button:not(:disabled):hover {
      background: var(--paper-sunk);
      color: var(--ink);
    }
    .bar button.danger:not(:disabled):hover {
      color: var(--bad);
    }
  }
  /* no hover on a touch screen: they are there, quietly */
  @media (hover: none) {
    .bar {
      opacity: 0.7;
      pointer-events: auto;
    }
  }

  .ledger {
    margin: 4px 0 10px;
    border-top: 1px solid var(--rule);
    border-bottom: 1px solid var(--rule);
  }
  .ledger:first-child {
    margin-top: 0;
  }
  .sum {
    margin: 0 0 10px;
    color: var(--ink-2);
    font-size: 14px;
  }
  .sum summary {
    cursor: pointer;
    color: var(--ink-3);
    font-weight: 560;
  }
  .sum p {
    margin: 6px 0 0;
    padding-left: 14px;
    border-left: 2px solid var(--rule);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 340px;
    overflow: auto;
    overscroll-behavior: contain;
  }
  .faint {
    color: var(--ink-3);
    margin: 4px 0 0;
    font-size: 13px;
  }
  .bashrow {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    padding: 7px 4px;
    font-size: 12.5px;
  }
  .prompt {
    color: var(--accent);
  }
  .exit {
    color: var(--bad);
    font-size: 12px;
  }
  .bashout {
    margin: 0 0 8px;
    padding: 10px 12px;
    background: var(--code-bg);
    border-radius: 6px;
    max-height: 360px;
    overflow: auto;
    overscroll-behavior: contain;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: 12.5px;
  }
  .notice {
    margin: 0;
    font-size: 13.5px;
    color: var(--ink-2);
  }

</style>
