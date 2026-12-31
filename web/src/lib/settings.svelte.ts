export type StreamFx = 'bounce' | 'fade' | 'ember' | 'none';
export type FontSize = 'small' | 'normal' | 'large';
export type FontFamily = 'maple' | 'system';
export type ToolImages = 'always' | 'expanded';
/** How subagent runs show above the message box: chips in the row with background tasks, or a bar like the task list. */
export type SubagentView = 'chips' | 'tray';
/** How the info tab shows the subagents set up: a family tree, or one line that opens. */
export type SubagentInfo = 'tree' | 'summary';

const KEY = 'pi-oven.settings';

interface Saved { fx: StreamFx; liveFx: StreamFx; font: FontSize; family: FontFamily; thinkingOpen: boolean; toolImages: ToolImages; metaContext: boolean; metaLimits: boolean; metaLimitText: boolean; extNotices: boolean; subagentView: SubagentView; subagentInfo: SubagentInfo; hideDupAccounts: boolean; liveIgnoreExt: string }
const defaults: Saved = { fx: 'bounce', liveFx: 'bounce', font: 'normal', family: 'maple', thinkingOpen: true, toolImages: 'always', metaContext: true, metaLimits: true, metaLimitText: true, extNotices: true, subagentView: 'chips', subagentInfo: 'tree', hideDupAccounts: false, liveIgnoreExt: '' };

/** Parse a comma/space-separated extension list (e.g. ".log, *.lock, map") into normalized ".ext" suffixes. */
function parseIgnoreExts(raw: string): string[] {
  const out: string[] = [];
  for (const part of raw.split(/[\s,;]+/)) {
    const clean = part.trim().replace(/^\*+/, '').replace(/^\.+/, '').toLowerCase();
    if (!clean || clean.includes('/')) continue;
    const ext = `.${clean}`;
    if (!out.includes(ext)) out.push(ext);
  }
  return out;
}

/** True when `path`'s file name ends with one of the excluded extensions. */
export function isLiveIgnored(path: string, exts: readonly string[] = settings.liveIgnoreList): boolean {
  if (!exts.length) return false;
  const slash = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  const base = (slash >= 0 ? path.slice(slash + 1) : path).toLowerCase();
  return exts.some((ext) => base.length > ext.length && base.endsWith(ext));
}

function read(): Saved {
  try {
    const v = { ...defaults, ...JSON.parse(localStorage.getItem(KEY) ?? '{}') };
    // A saved value this version does not know (an older font choice) means the system font.
    if (v.fx !== 'bounce' && v.fx !== 'fade' && v.fx !== 'ember' && v.fx !== 'none') v.fx = defaults.fx;
    if (v.liveFx !== 'bounce' && v.liveFx !== 'fade' && v.liveFx !== 'ember' && v.liveFx !== 'none') v.liveFx = defaults.liveFx;
    if (v.family !== 'maple' && v.family !== 'system') v.family = 'system';
    if (v.toolImages !== 'always' && v.toolImages !== 'expanded') v.toolImages = 'always';
    if (v.subagentView !== 'chips' && v.subagentView !== 'tray') v.subagentView = 'chips';
    if (v.subagentInfo !== 'tree' && v.subagentInfo !== 'summary') v.subagentInfo = 'tree';
    if (typeof v.liveIgnoreExt !== 'string') v.liveIgnoreExt = '';
    return v;
  } catch { return defaults; }
}

class Settings {
  #s = $state<Saved>(read());

  get fx() { return this.#s.fx; }
  get liveFx() { return this.#s.liveFx; }
  get font() { return this.#s.font; }
  get family() { return this.#s.family; }
  get thinkingOpen() { return this.#s.thinkingOpen; }
  get toolImages() { return this.#s.toolImages; }
  /** What the row under the message box shows: the context ring, the plan-limit ring, and that ring's number. */
  get metaContext() { return this.#s.metaContext !== false; }
  get metaLimits() { return this.#s.metaLimits !== false; }
  get metaLimitText() { return this.#s.metaLimitText !== false; }
  /** Banners extensions show for their own news ("… loaded"). */
  get extNotices() { return this.#s.extNotices !== false; }
  get subagentView() { return this.#s.subagentView; }
  get subagentInfo() { return this.#s.subagentInfo; }
  /** The info tab shows only the account in use for each provider (its card refills when the account changes). */
  get hideDupAccounts() { return this.#s.hideDupAccounts === true; }
  /** Comma/space-separated extensions excluded from the files tab's live change marks and auto-follow. */
  get liveIgnoreExt() { return this.#s.liveIgnoreExt; }
  liveIgnoreList = $derived(parseIgnoreExts(this.#s.liveIgnoreExt));

  set<K extends keyof Saved>(key: K, value: Saved[K]) {
    this.#s[key] = value;
    try { localStorage.setItem(KEY, JSON.stringify(this.#s)); } catch { /* private mode */ }
    if (key === 'font' || key === 'family') this.apply();
  }

  apply() {
    const px = { small: '14px', normal: '15px', large: '16.5px' }[this.#s.font];
    const root = document.documentElement.style;
    root.setProperty('--fs', px);
    // Maple is the default and what is not in it falls to the system font; the other choice is the system font alone.
    if (this.#s.family === 'system') root.setProperty('--font-ui', "system-ui, -apple-system, 'Apple SD Gothic Neo', 'Noto Sans KR', 'Malgun Gothic', 'Segoe UI', sans-serif");
    else root.removeProperty('--font-ui');
  }
}

export const settings = new Settings();

// Where the API lives. Empty means "the server that served this page"; a Tauri build points it elsewhere.
const SERVER_KEY = 'pi-oven.server';
function readServerUrl(): string {
  try { return (localStorage.getItem(SERVER_KEY) ?? '').replace(/\/+$/, ''); } catch { return ''; }
}
class ServerUrlStore {
  #v = $state(readServerUrl());
  get value(): string {
    return this.#v;
  }
  set value(v: string) {
    const clean = v.trim().replace(/\/+$/, '');
    this.#v = clean;
    try { clean ? localStorage.setItem(SERVER_KEY, clean) : localStorage.removeItem(SERVER_KEY); } catch { /* private mode */ }
  }
}
export const serverUrl = new ServerUrlStore();
