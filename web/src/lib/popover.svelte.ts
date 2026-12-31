// Small popovers (the model and permission choices, the + menu, the header's "more"): each open one registers in the
// shared LIFO overlay stack so hardware Back closes the newest surface cleanly.
import { overlays } from './overlays.svelte';

/** Call from an `$effect` while the popover is shown; returns the cleanup that takes it off the stack. */
export function trackPopover(close: () => void): () => void {
  return overlays.track('popover', close);
}
