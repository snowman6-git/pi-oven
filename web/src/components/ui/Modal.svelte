<script lang="ts">
  import type { Snippet } from 'svelte';

  // Reusable modal dialog shell with safe showModal guard and optional mobile fullscreen layout.
  let {
    open = true,
    fullscreenMobile = false,
    blurOnOpen = false,
    width = '520px',
    height,
    maxHeight,
    overflow,
    labelledby,
    describedby,
    label,
    dialog = $bindable<HTMLDialogElement | undefined>(),
    onclose,
    oncancel,
    children,
  }: {
    open?: boolean;
    fullscreenMobile?: boolean;
    blurOnOpen?: boolean;
    width?: string;
    height?: string;
    maxHeight?: string;
    overflow?: string;
    labelledby?: string;
    describedby?: string;
    label?: string;
    dialog?: HTMLDialogElement;
    onclose?: () => void;
    oncancel?: (e: Event) => void;
    children: Snippet<[HTMLDialogElement | undefined]>;
  } = $props();

  $effect(() => {
    if (!dialog) return;
    if (open && !dialog.open) {
      dialog.showModal();
      if (blurOnOpen) (document.activeElement as HTMLElement | null)?.blur();
    } else if (!open && dialog.open) {
      dialog.close();
    }
  });
</script>

<dialog
  bind:this={dialog}
  class:fs-mobile={fullscreenMobile}
  style:--modal-w={width}
  style:--modal-h={height}
  style:--modal-mh={maxHeight}
  style:--modal-ov={overflow}
  aria-labelledby={labelledby}
  aria-describedby={describedby}
  aria-label={label}
  {oncancel}
  {onclose}
>
  {@render children(dialog)}
</dialog>

<style>
  dialog {
    border: 1px solid var(--rule);
    border-radius: 14px;
    background: var(--raised);
    color: var(--ink);
    padding: 0;
    width: min(var(--modal-w, 520px), calc(100vw - 24px));
    height: var(--modal-h, fit-content);
    max-height: var(--modal-mh, calc(100dvh - 24px));
    overflow: var(--modal-ov, auto);
    box-shadow: var(--shadow);
  }
  dialog::backdrop {
    background: var(--scrim);
  }
  @media (max-width: 720px) {
    dialog.fs-mobile {
      width: 100%;
      max-width: none;
      height: 100dvh;
      max-height: none;
      margin: 0;
      border: 0;
      border-radius: 0;
      box-shadow: none;
    }
  }
</style>
