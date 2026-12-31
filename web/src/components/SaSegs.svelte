<script lang="ts">
  // One small bar per agent of a subagent run, in its colour: done (green), working (amber),
  // waiting (the rule), failed (red). Shared by the chip and the tray.
  import type { Step } from '../addons/subagents';

  let { steps, max = 6 }: { steps: Step[]; max?: number } = $props();
  // with more agents than fit, the first `max - 1` show and the last bar stands for the rest (its colour: the busiest)
  const shown = $derived.by(() => {
    if (steps.length <= max) return steps.map((s) => s.status);
    const head = steps.slice(0, max - 1).map((s) => s.status);
    const rest = steps.slice(max - 1);
    const tail = rest.some((s) => s.status === 'running') ? 'running' : rest.some((s) => s.status === 'failed') ? 'failed' : rest.every((s) => s.status === 'done') ? 'done' : 'pending';
    return [...head, tail];
  });
</script>

<span class="segs" aria-hidden="true">
  {#each shown as st, i (i)}<i class={st}></i>{/each}
</span>

<style>
  .segs {
    flex: none;
    display: inline-flex;
    gap: 3px;
  }
  i {
    width: 5px;
    height: 14px;
    border-radius: 2px;
    background: var(--rule);
  }
  i.done {
    background: var(--ok);
  }
  i.failed {
    background: var(--bad);
  }
  i.running {
    background: var(--heat);
    position: relative;
  }
</style>
