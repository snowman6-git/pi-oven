// The phone app shows the server's page in its only window, and an Android WebView cannot open a second window.
// Every clicked link (including same-origin target="_blank", mailto:, tel:) and window.open() call is routed to the
// dedicated `pi-oven-external://open?u=...` scheme, which the native Tauri shell intercepts and opens in the system
// browser while the WebView stays put on the server page without triggering `beforeunload`.

let suppressingUnload = false;
let suppressTimer: ReturnType<typeof setTimeout> | undefined;

/** True briefly while handing a link to the native shell so `beforeunload` does not warn about leaving the page. */
export function isExternalNav(): boolean {
  return suppressingUnload;
}

function externalTarget(href: string): string | null {
  const raw = href.trim();
  if (!raw || raw.startsWith('#')) return null;
  try {
    const u = new URL(raw, location.href);
    if (u.protocol === 'http:' || u.protocol === 'https:' || u.protocol === 'mailto:' || u.protocol === 'tel:') {
      return u.href;
    }
  } catch { /* invalid URL */ }
  return null;
}

function openExternal(url: string) {
  suppressingUnload = true;
  clearTimeout(suppressTimer);
  suppressTimer = setTimeout(() => { suppressingUnload = false; }, 250);
  location.href = `pi-oven-external://open?u=${encodeURIComponent(url)}`;
}

export function phoneLinks() {
  if (!(window as unknown as { __piOvenPhone?: boolean }).__piOvenPhone) return;
  document.addEventListener(
    'click',
    (e) => {
      if (e.defaultPrevented || e.button !== 0) return;
      const a = (e.target as Element | null)?.closest?.('a[href]') as HTMLAnchorElement | null;
      if (!a || a.hasAttribute('download')) return;
      const raw = a.getAttribute('href')?.trim() ?? '';
      if (!raw || (raw.startsWith('#') && a.target !== '_blank')) return;
      const target = externalTarget(a.href);
      if (!target) return;
      e.preventDefault();
      e.stopPropagation();
      openExternal(target);
    },
    true,
  );
  const open = window.open.bind(window);
  window.open = ((url?: string | URL, ...rest: unknown[]) => {
    const href = url == null ? '' : String(url);
    const target = href ? externalTarget(href) : null;
    if (target) {
      openExternal(target);
      return null;
    }
    return open(url, ...(rest as [string?, string?]));
  }) as typeof window.open;
}
