// Responsive viewport breakpoints, sidebar/inspector geometry, and theme persistence.

export type Theme = 'auto' | 'light' | 'dark';
export type InspectorTab = 'info' | 'files' | 'git' | 'point';

function load<T>(key: string, fallback: T): T {
  try { const v = localStorage.getItem(key); return v == null ? fallback : (JSON.parse(v) as T); } catch { return fallback; }
}
function save(key: string, v: unknown) {
  try { localStorage.setItem(key, JSON.stringify(v)); } catch { /* private mode */ }
}

export class LayoutState {
  /** Phones and small tablets: panels are drawers instead of columns. */
  narrow = $state(false);
  inspectorDrawer = $state(false);
  // (the diff tab is part of the file tab now)
  inspectorTab = $state<InspectorTab>(((v: string) => (v === 'diff' ? 'files' : v) as InspectorTab)(load<string>('pi-oven.inspector-tab', 'info')));
  inspectorW = $state(Math.min(760, Math.max(280, load('pi-oven.inspector-w', 340))));
  /** The session list folded to a strip of icons. */
  sidebarFolded = $state(load('pi-oven.sidebar-folded', false));
  /** Wider than the width where the list becomes a drawer. */
  wide = $state(true);
  foldAnim = $state(false);
  sidebarOpen = $state(false);
  inspectorOpen = $state(load('pi-oven.inspector', true));
  theme = $state<Theme>(load('pi-oven.theme', 'dark'));

  #watchingViewport = false;
  #foldTimer: ReturnType<typeof setTimeout> | undefined;

  constructor(private onSidebarFolded?: () => void) {}

  /** The list as an icon strip: only where it is a column, never as the phone drawer. */
  get rail(): boolean {
    return this.wide && this.sidebarFolded;
  }

  get showInspector(): boolean {
    return this.narrow ? this.inspectorDrawer : this.inspectorOpen;
  }

  toggleSidebarFold() {
    this.sidebarFolded = !this.sidebarFolded;
    save('pi-oven.sidebar-folded', this.sidebarFolded);
    if (this.sidebarFolded) this.onSidebarFolded?.();
    this.foldAnim = true;
    clearTimeout(this.#foldTimer);
    this.#foldTimer = setTimeout(() => (this.foldAnim = false), 260);
  }

  setInspectorTab(tab: InspectorTab) {
    this.inspectorTab = tab;
    save('pi-oven.inspector-tab', tab);
  }

  /** Show the right panel on a given tab (from a menu item, for instance). */
  openInspector(tab: InspectorTab) {
    this.setInspectorTab(tab);
    if (this.narrow) this.inspectorDrawer = true;
    else if (!this.inspectorOpen) {
      this.inspectorOpen = true;
      save('pi-oven.inspector', true);
    }
  }

  setInspectorWidth(w: number, persist = false) {
    this.inspectorW = Math.min(760, Math.max(280, Math.round(w)));
    if (persist) save('pi-oven.inspector-w', this.inspectorW);
  }

  toggleInspector() {
    if (this.narrow) {
      this.inspectorDrawer = !this.inspectorDrawer;
      return;
    }
    this.inspectorOpen = !this.inspectorOpen;
    save('pi-oven.inspector', this.inspectorOpen);
  }

  watchViewport() {
    if (this.#watchingViewport) return;
    this.#watchingViewport = true;
    const mq = window.matchMedia('(max-width: 1100px)');
    const sync = () => {
      this.narrow = mq.matches;
      if (!mq.matches) this.inspectorDrawer = false;
    };
    sync();
    mq.addEventListener('change', sync);
    const wq = window.matchMedia('(min-width: 901px)');
    const syncWide = () => (this.wide = wq.matches);
    syncWide();
    wq.addEventListener('change', syncWide);
  }

  setTheme(theme: Theme) {
    this.theme = theme;
    save('pi-oven.theme', theme);
    this.applyTheme();
  }

  applyTheme() {
    document.documentElement.setAttribute('data-theme', this.theme);
  }
}
