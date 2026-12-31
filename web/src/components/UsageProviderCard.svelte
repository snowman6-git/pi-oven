<script module lang="ts">
  import type { UsageRow } from '../lib/api';

  export interface UsageProviderData {
    provider: string;
    color: string;
    total: number;
    sum: UsageRow;
    models: UsageRow[];
    perDay: Map<string, number>;
  }
</script>

<script lang="ts">
  import { locale } from '../lib/i18n';
  import { t } from '../lib/i18n.svelte';
  import { providerIcon, providerName } from '../lib/limits';
  import { compactNumber } from '../lib/util';
  import Icon from './Icon.svelte';

  let {
    card,
    cells,
    modelsOpen = false,
    ontoggleModels,
  }: {
    card: UsageProviderData;
    cells: string[] | null;
    modelsOpen?: boolean;
    ontoggleModels: () => void;
  } = $props();

  const total = (r: UsageRow) => r.input + r.output + r.cacheRead + r.cacheWrite;
  const money = (n: number) => `$${n.toFixed(n < 1 ? 3 : 2)}`;
  const ratio = (r: UsageRow) => {
    const all = r.input + r.cacheRead + r.cacheWrite;
    return all ? Math.round((r.cacheRead / all) * 100) : 0;
  };
  /** A day's cell: the provider's colour, stronger on a busier day; nothing on a day without use. */
  const cellBg = (v: number, max: number, color: string) =>
    v ? `color-mix(in srgb, ${color} ${22 + Math.round((v / max) * 78)}%, var(--paper-sunk))` : '';

  const icon = $derived(providerIcon(card.provider));
  const max = $derived(Math.max(1, ...(cells ?? []).map((d) => card.perDay.get(d) ?? 0)));
</script>

<div class="prov">
  <div class="name">
    <span class="sw" style:background={card.color}></span>
    {#if icon}<Icon name={icon} size={14} />{/if}
    <b>{providerName(card.provider)}</b>
    <span class="v">{compactNumber(card.total)}</span>
  </div>
  <dl>
    <dt>{t('usage.requests')}</dt><dd>{card.sum.requests.toLocaleString(locale())}</dd>
    <dt>{t('usage.input')}</dt><dd>{card.sum.input.toLocaleString(locale())}</dd>
    <dt>{t('usage.cacheRead')}</dt><dd>{card.sum.cacheRead.toLocaleString(locale())}</dd>
    <dt>{t('usage.cacheWrite')}</dt><dd>{card.sum.cacheWrite.toLocaleString(locale())}</dd>
    <dt>{t('usage.output')}</dt><dd>{card.sum.output.toLocaleString(locale())}</dd>
    <dt>{t('usage.cacheRatio')}</dt><dd>{ratio(card.sum)}%</dd>
    <dt>{t('usage.apiCostRow')}</dt>
    {#if card.sum.cost > 0}<dd>{money(card.sum.cost)}</dd>{:else}<dd class="na">{t('usage.noPrice')}</dd>{/if}
  </dl>
  {#if cells}
    <div class="cells" class:dense={cells.length > 7} role="img" aria-label={t('usage.perDay')}>
      {#each cells as d (d)}
        {@const v = card.perDay.get(d) ?? 0}
        <i class:on={v > 0} style:background={cellBg(v, max, card.color)} title="{d} · {compactNumber(v)}"></i>
      {/each}
    </div>
    <div class="axis"><span>{t('usage.daysAgo', { n: cells.length - 1 })}</span><span>{t('usage.today')}</span></div>
  {/if}
  <button type="button" class="more-btn" aria-expanded={modelsOpen} onclick={ontoggleModels}>
    <span class="arr2" class:open={modelsOpen}><Icon name="right" size={12} /></span>{t('usage.models')} {card.models.length}
  </button>
  {#if modelsOpen}
    <ul class="models">
      {#each card.models as m (m.model)}
        <li><span class="mono mname" title={m.model}>{m.model}</span><span class="mono">{compactNumber(total(m))} · {m.requests.toLocaleString(locale())}</span></li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .prov {
    margin-top: 12px;
    padding-top: 12px;
    border-top: 1px solid var(--rule);
    min-width: 0;
  }
  .name {
    display: flex;
    align-items: center;
    gap: 7px;
    font-size: 13px;
  }
  .sw {
    width: 8px;
    height: 8px;
    flex: none;
    border-radius: 2px;
  }
  .v {
    margin-left: auto;
    font-family: var(--font-mono);
    font-weight: 700;
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
  }
  dl {
    display: grid;
    grid-template-columns: 1fr auto;
    gap: 3px 12px;
    margin: 8px 0 0;
    font-size: 12.5px;
  }
  dt {
    color: var(--ink-2);
  }
  dd {
    margin: 0;
    text-align: right;
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }
  dd.na {
    font-family: inherit;
    color: var(--ink-3);
  }
  /* one small rounded square per day, the provider's colour stronger on a busier day */
  .cells {
    display: flex;
    gap: 3px;
    margin-top: 10px;
  }
  .cells i {
    flex: 1 1 0;
    height: 12px;
    border-radius: 2px;
    background: var(--paper-sunk);
    box-shadow: inset 0 0 0 1px var(--rule);
  }
  .cells i.on {
    box-shadow: none;
  }
  .cells.dense {
    gap: 2px;
  }
  .cells.dense i {
    border-radius: 1.5px;
  }
  .axis {
    display: flex;
    justify-content: space-between;
    margin-top: 4px;
    font-size: 10.5px;
    color: var(--ink-3);
  }
  .arr2 {
    display: inline-flex;
    flex: none;
    color: var(--ink-3);
    transition: transform 0.16s;
  }
  .arr2.open {
    transform: rotate(90deg);
  }
  .more-btn {
    display: flex;
    align-items: center;
    gap: 4px;
    margin-top: 8px;
    padding: 2px 0;
    font-size: 12.5px;
    color: var(--ink-2);
  }
  .models {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
    display: grid;
    gap: 4px;
    font-size: 12px;
  }
  .models li {
    display: flex;
    justify-content: space-between;
    gap: 10px;
    min-width: 0;
  }
  .mname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--ink-2);
  }
  @media (prefers-reduced-motion: reduce) {
    .arr2 {
      transition: none;
    }
  }
</style>
