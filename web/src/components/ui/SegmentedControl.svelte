<script module lang="ts">
  // Segmented radiogroup control shared across Settings and inspector cards.
  export interface SegOption<V extends string = string> {
    value: V;
    label: string;
    lang?: string;
    style?: string;
  }
</script>

<script lang="ts" generics="T extends string">

  let {
    options,
    value,
    label,
    disabled = false,
    onselect,
  }: {
    options: readonly SegOption<T>[];
    value: T;
    label: string;
    disabled?: boolean;
    onselect: (next: T) => void;
  } = $props();

  function onKey(e: KeyboardEvent) {
    if (disabled || options.length < 2) return;
    const step = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const idx = Math.max(0, options.findIndex((o) => o.value === value));
    const next = options[(idx + step + options.length) % options.length];
    onselect(next.value);
    queueMicrotask(() => (e.currentTarget as HTMLElement).querySelector<HTMLElement>('[aria-checked="true"]')?.focus());
  }
</script>

<div class="seg" class:off={disabled} role="radiogroup" aria-label={label} tabindex="-1" onkeydown={onKey}>
  {#each options as opt (opt.value)}
    {@const on = value === opt.value}
    <button
      type="button"
      role="radio"
      lang={opt.lang}
      style={opt.style}
      aria-checked={on}
      tabindex={on && !disabled ? 0 : -1}
      class:on
      {disabled}
      onclick={() => onselect(opt.value)}
    >{opt.label}</button>
  {/each}
</div>

<style>
  .seg {
    display: inline-flex;
    border: 1px solid var(--rule);
    border-radius: 10px;
    padding: 3px;
    gap: 2px;
    background: var(--paper);
  }
  .seg.off {
    opacity: 0.5;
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
  .seg button:disabled {
    cursor: default;
  }
</style>
