<script lang="ts">
  // GPU-composited progress / meter bar using transform: scaleX(...) with semantic fill tones.
  let {
    value,
    max = 100,
    label,
    level = 'accent',
    height = 6,
  }: {
    value: number;
    max?: number;
    label: string;
    level?: 'accent' | 'warm' | 'bad' | 'ok';
    height?: number;
  } = $props();

  const ratio = $derived(max > 0 ? Math.min(1, Math.max(0, value / max)) : 0);
</script>

<div
  class="meter"
  role="meter"
  aria-valuenow={Math.round(value)}
  aria-valuemin="0"
  aria-valuemax={max}
  aria-label={label}
  style:height="{height}px"
>
  <i class={level} style:transform="scaleX({ratio})"></i>
</div>

<style>
  .meter {
    width: 100%;
    border-radius: 3px;
    background: var(--rule);
    overflow: hidden;
  }
  .meter i {
    display: block;
    height: 100%;
    background: var(--accent);
    transform-origin: left;
    transition: transform 0.35s ease-out;
  }
  .meter i.warm {
    background: var(--heat);
  }
  .meter i.bad {
    background: var(--bad);
  }
  .meter i.ok {
    background: var(--ok);
  }
  @media (prefers-reduced-motion: reduce) {
    .meter i {
      transition: none;
    }
  }
</style>
