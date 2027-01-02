import type { BgTask, DirListing, RuntimeInfo, SessionSummary, ThinkingLevel } from './protocol';
import type { LimitWire, LimitProblemWire } from './limits';
import type { Entry } from './tree';

import { serverUrl } from './settings.svelte';
import { currentLang } from './i18n';
import { tokenFromHash } from './util';

const TOKEN_KEY = 'pi-oven.token';

export class AuthError extends Error {
  constructor(readonly why: 'wrong' | 'locked' = 'wrong') {
    super(why);
  }
}
/** A refused request, with the status and whatever the server said (a save that lost a race says which revision is on disk). */
export class HttpError extends Error {
  constructor(message: string, readonly status: number, readonly body: any = null) {
    super(message);
  }
}

/** The 100h mode's switch. `available` is false when the server has no retry extension. */
export interface LongMode { enabled: boolean; available: boolean }
export interface ResumeSettings { enabled: boolean; text: string }
export interface AutoCompactSettings {
  idleEnabled: boolean; idleMinutes: number; minTokens: number;
  limitEnabled: boolean; limitPercent: number; limitAction: 'compact' | 'summary' | 'commit' | 'custom'; limitPrompt: string;
  /** "provider/modelId" that writes the summary; null: the conversation's own model */
  model: string | null;
  /** "default": serialized summary; "last_page": append summary prompt to live prefix for KV cache reuse */
  mode: 'default' | 'last_page';
}
export interface PiCompaction { keepRecentTokens: number | null; default: number }
export type AgentsMdPlacement = 'default' | 'start' | 'end';
export interface AgentsMdView {
  path: string;
  exists: boolean;
  content: string;
  bytes: number;
  rev: string;
  placement: AgentsMdPlacement;
  reinforceCwd: boolean;
  shadowedBy: string | null;
}

/** One saved login per server: switching to another address must not send it this one's token. The page's own
    server keeps the plain key, so a login saved before this still works. */
const tokenKey = () => (serverUrl.value ? `${TOKEN_KEY}@${serverUrl.value}` : TOKEN_KEY);

export const auth = {
  get token(): string | null {
    try { return localStorage.getItem(tokenKey()); } catch { return null; }
  },
  set token(v: string | null) {
    try { v ? localStorage.setItem(tokenKey(), v) : localStorage.removeItem(tokenKey()); } catch { /* private mode */ }
    // ask the browser not to evict the saved login when it is short of space
    if (v) void navigator.storage?.persist?.().catch(() => {});
  },
  /** The secret from `#token=…` (the printed URL, or what the app's first screen sends: a token or a password,
      URL-encoded). Kept in memory only: it is traded for a session token (`api.login`) when there is none saved or
      the saved one is refused. */
  pending: null as string | null,
  /** Take `#token=…` out of the address bar into `pending`. */
  captureFromHash() {
    const v = tokenFromHash(location.hash);
    if (v) {
      this.pending = v;
      history.replaceState(null, '', location.pathname + location.search);
    }
  },
};

/** A short name for this browser, for the list of logged-in devices. */
function deviceName(): string {
  if ((window as unknown as { __piOvenBack?: unknown }).__piOvenBack) return 'pi-oven app';
  const ua = navigator.userAgent;
  const browser = /Edg\//.test(ua) ? 'Edge' : /OPR\//.test(ua) ? 'Opera' : /Firefox\//.test(ua) ? 'Firefox' : /Chrome\//.test(ua) ? 'Chrome' : /Safari\//.test(ua) ? 'Safari' : 'Browser';
  const os = /Android/.test(ua) ? 'Android' : /iPhone|iPad/.test(ua) ? 'iOS' : /Windows/.test(ua) ? 'Windows' : /Mac OS/.test(ua) ? 'macOS' : /Linux/.test(ua) ? 'Linux' : '';
  return os ? `${browser} · ${os}` : browser;
}

export interface AuthSession { id: string; device: string; createdAt: number; lastUsedAt: number }

/** Background reads (polling, refreshing what is on screen) give up after a while: on a phone that slept or a link that
    dropped without telling, a fetch can hang for minutes, and everything waiting behind it (a refresh marked busy, a
    poll that schedules its next round after this one) would freeze with it. What the person started has no limit. */
const BG = 15_000;

/** Optional central callback invoked whenever any HTTP request receives 401 or 429 (auth lock). */
let onAuthError: ((why: 'wrong' | 'locked') => void) | null = null;
export function setAuthHandler(fn: (why: 'wrong' | 'locked') => void) {
  onAuthError = fn;
}

/** A token the server refused is dropped, unless another login replaced it meanwhile (an old request's answer must
    not sign the new login out). */
export function forget(sent: string | null) {
  if (sent && auth.token === sent) auth.token = null;
}

interface RequestOptions {
  timeoutMs?: number;
  noAuth?: boolean;
  /** Keep a 404 response intact instead of throwing HttpError (used by taskOutput when nothing is written yet). */
  allow404?: boolean;
  /** Skip invoking the global auth transition callback (used by login itself). */
  suppressAuthHook?: boolean;
}

/** Single unified HTTP primitive: attaches auth + language headers, manages combined AbortController/timeout,
    and normalizes 401 / 429 / network / timeout errors across JSON, text, blob, and SSE endpoints. */
async function request(path: string, init: RequestInit = {}, opts: RequestOptions = {}): Promise<Response> {
  const { timeoutMs = 0, noAuth = false, allow404 = false, suppressAuthHook = false } = opts;
  const headers = new Headers(init.headers);
  const sent = noAuth ? null : auth.token;
  if (sent) headers.set('Authorization', `Bearer ${sent}`);
  headers.set('X-Pi-Oven-Lang', currentLang());
  if (init.body && !headers.has('Content-Type')) headers.set('Content-Type', 'application/json');

  const ctl = timeoutMs > 0 ? new AbortController() : null;
  let timedOut = false;
  const callerSignal = init.signal;
  const onCallerAbort = () => ctl?.abort();
  if (ctl && callerSignal) {
    if (callerSignal.aborted) ctl.abort();
    else callerSignal.addEventListener('abort', onCallerAbort, { once: true });
  }
  const timer = ctl ? setTimeout(() => { timedOut = true; ctl.abort(); }, timeoutMs) : undefined;
  try {
    let res: Response;
    try {
      res = await fetch(serverUrl.value + path, { ...init, headers, signal: ctl ? ctl.signal : callerSignal });
    } catch (e) {
      if (timedOut) throw new Error('timeout');
      if (callerSignal?.aborted) throw e;
      throw new Error('network');
    }
    if (res.status === 401) {
      if (!noAuth) forget(sent);
      if (!suppressAuthHook) onAuthError?.('wrong');
      throw new AuthError('wrong');
    }
    if (res.status === 429) {
      if (!suppressAuthHook) onAuthError?.('locked');
      throw new AuthError('locked');
    }
    if (!res.ok && !(allow404 && res.status === 404)) {
      const body = await res.json().catch(() => null);
      throw new HttpError(body?.error ?? `${res.status} ${res.statusText}`, res.status, body);
    }
    return res;
  } finally {
    clearTimeout(timer);
    if (ctl && callerSignal) callerSignal.removeEventListener('abort', onCallerAbort);
  }
}

async function call<T>(path: string, init: RequestInit = {}, timeoutMs = 0): Promise<T> {
  const res = await request(path, init, { timeoutMs });
  return res.status === 204 ? (undefined as T) : res.json();
}

/** What the server's background check last found (first 12 hex digits of SHA-256 against the newest release). */
export interface OvenStatus { auto: boolean; available: boolean; tag: string | null; latest: string | null; current: string | null; checkedAt: number | null }

export interface OvenRelease { tag: string; current: string | null; latest: string; upToDate: boolean; updatedAt: string; notes: string }

export interface About {
  pi: string | null;
  oven: string;
  packages: { source: string; name: string; version?: string; description?: string }[];
  mcp: { name: string; transport?: string; tools?: number; prompts?: number; configured: boolean; disabled: boolean }[];
}

/** What pi-updater offered at the last session start: pi `[current, latest]` and/or package names. */
export interface UpdateOffer { pi?: [string, string]; extensions: string[] }
export interface UpdateStatus { offer: UpdateOffer | null; running: boolean }
export type UpdateTarget = 'pi' | 'extensions' | 'all';
export interface UpdateResult { ok: boolean; code: number | null; output: string }

export interface SessionTree { path: string; cwd: string; leafId: string | null; entries: Entry[]; labels: Record<string, string> }
export interface Branched { path: string; id: string; cwd: string; entries: number; text: string | null }
export interface GitFile { path: string; status: string; staged: boolean; unstaged: boolean; added: number | null; removed: number | null }
export interface GitCommit { hash: string; subject: string; when: number }
export interface GitOverview { repo: boolean; branch: string | null; root: string | null; files: GitFile[]; truncated: boolean; commits: GitCommit[] }

async function callText(path: string, timeoutMs = 0): Promise<string> {
  const res = await request(path, {}, { timeoutMs });
  return res.text();
}

export interface FileEntry { name: string; kind: 'dir' | 'file'; size: number; mtime: number; link: boolean; blocked: boolean }
export interface FileListing { path: string; entries: FileEntry[]; truncated: boolean }
export interface FileText { path: string; content: string; rev: string; mtime: number; size: number; eol: 'lf' | 'crlf'; bom: boolean }
export interface FileStat { rev: string; mtime: number; size: number }

export interface ModelProvider {
  name: string;
  baseUrl?: string;
  api?: string;
  key: { kind: 'none' | 'literal' | 'env' | 'command'; hint?: string };
  models: { id: string; name?: string; reasoning: boolean; image: boolean; xhigh: boolean; max: boolean; contextWindow?: number; maxTokens?: number }[];
}
export interface ModelsConfig { path: string; providers: ModelProvider[]; apis: string[] }
export interface ModelForm {
  provider: string;
  baseUrl: string;
  api: string;
  /** Left out: keep the key that is there. Empty: take it away. */
  apiKey?: string;
  model?: { id: string; name?: string; reasoning: boolean; image: boolean; xhigh: boolean; max: boolean; contextWindow?: number; maxTokens?: number };
}

export const api = {
  modelsConfig: () => call<ModelsConfig>('/api/models/config'),
  saveModel: (body: ModelForm) => call<void>('/api/models/config', { method: 'POST', body: JSON.stringify(body) }),
  removeModel: (provider: string, model?: string) =>
    call<void>(`/api/models/config?provider=${encodeURIComponent(provider)}${model ? `&model=${encodeURIComponent(model)}` : ''}`, { method: 'DELETE' }),
  probeModels: (body: { baseUrl: string; apiKey?: string; provider?: string }) =>
    call<{ ids: string[] }>('/api/models/probe', { method: 'POST', body: JSON.stringify(body) }),
  sessionTree: (path: string) => call<SessionTree>(`/api/sessions/tree?path=${encodeURIComponent(path)}`),
  /** A copy of the session that belongs to another folder (the original stays). */
  moveSession: (path: string, cwd: string) =>
    call<Branched>('/api/sessions/move', { method: 'POST', body: JSON.stringify({ path, cwd }) }),
  /** A new session file holding only the way from the start to `leaf` (null: nothing before the message). */
  branchSession: (path: string, leaf: string | null, textOf?: string) =>
    call<Branched>('/api/sessions/branch', { method: 'POST', body: JSON.stringify({ path, leaf, textOf }) }),
  git: (id: string) => call<GitOverview>(`/api/runtimes/${id}/git`),
  gitStage: (id: string, paths: string[], stage: boolean) =>
    call<void>(`/api/runtimes/${id}/git/stage`, { method: 'POST', body: JSON.stringify({ paths, stage }) }),
  gitCommit: (id: string, message: string) =>
    call<{ hash: string }>(`/api/runtimes/${id}/git/commit`, { method: 'POST', body: JSON.stringify({ message }) }),
  /** The newest saved state of an extension (`appendEntry`) on the branch the session stands on, or null. */
  sessionState: (path: string, type: string) => call<{ data: unknown }>(`/api/sessions/state?path=${encodeURIComponent(path)}&type=${encodeURIComponent(type)}`, {}, BG),
  /** Subscription accounts pi-oven keeps beside pi's sign-in (no tokens: who, plan, in use, limited). */
  accounts: () => call<AccountsView>('/api/accounts', {}, BG * 2), // may ask the provider who a new sign-in is
  switchAccount: (id: string) => call<AccountsView>('/api/accounts/switch', { method: 'POST', body: JSON.stringify({ id }) }, BG * 4),
  removeAccount: (id: string) => call<AccountsView>('/api/accounts/remove', { method: 'POST', body: JSON.stringify({ id }) }, BG * 4),
  setBaton: (b: { enabled?: boolean; crossProvider?: boolean; targets?: BatonTarget[]; returnHome?: boolean }) => call<AccountsView>('/api/accounts/baton', { method: 'PUT', body: JSON.stringify(b) }, BG * 4),
  loginStart: (provider: string) => call<AccountsView>('/api/accounts/login', { method: 'POST', body: JSON.stringify({ provider }) }, BG * 4),
  loginInput: (text: string) => call<void>('/api/accounts/login/input', { method: 'POST', body: JSON.stringify({ text }) }, BG * 4),
  loginCancel: () => call<void>('/api/accounts/login', { method: 'DELETE' }, BG * 4),
  usageStats: (tz: number) => call<UsageStats>(`/api/usage/stats?tz=${tz}`, {}, BG),
  /** The subagents set up (pi-subagents' definitions with the settings' overrides applied). */
  subagentAgents: (runtime?: string) => call<{ agents: AgentDef[] }>(`/api/subagents/agents${runtime ? `?runtime=${encodeURIComponent(runtime)}` : ''}`, {}, BG),
  /** How a background subagent run is going (its runner's status.json, trimmed). */
  subagentStatus: (dir: string) => call<any>(`/api/subagents/status?dir=${encodeURIComponent(dir)}`, {}, BG),
  tailSession: (path: string, custom?: string) =>
    call<{ lines: string[] }>(`/api/sessions/tail?path=${encodeURIComponent(path)}&n=25${custom ? `&custom=${encodeURIComponent(custom)}` : ''}`, {}, BG),
  files: (id: string, path = '') => call<FileListing>(`/api/runtimes/${id}/files?path=${encodeURIComponent(path)}`),
  /** `bg`: a read the person did not ask for (polling), which gives up after a while */
  readFile: (id: string, path: string, bg = false) => call<FileText>(`/api/runtimes/${id}/files/read?path=${encodeURIComponent(path)}`, {}, bg ? BG : 0),
  writeFile: (id: string, body: { path: string; content: string; rev?: string | null; overwrite?: boolean; eol?: string; bom?: boolean }) =>
    call<{ rev: string; mtime: number; size: number }>(`/api/runtimes/${id}/files/write`, { method: 'PUT', body: JSON.stringify(body) }),
  createFile: (id: string, path: string, kind: 'file' | 'dir') =>
    call<void>(`/api/runtimes/${id}/files/create`, { method: 'POST', body: JSON.stringify({ path, kind }) }),
  renameFile: (id: string, from: string, to: string) =>
    call<void>(`/api/runtimes/${id}/files/rename`, { method: 'POST', body: JSON.stringify({ from, to }) }),
  deleteFile: (id: string, path: string) => call<void>(`/api/runtimes/${id}/files?path=${encodeURIComponent(path)}`, { method: 'DELETE' }),
  statFiles: (id: string, paths: string[]) =>
    call<Record<string, FileStat | null>>(`/api/runtimes/${id}/files/stat`, { method: 'POST', body: JSON.stringify({ paths }) }, BG),
  gitDiff: (id: string, path: string) => callText(`/api/runtimes/${id}/git/diff?path=${encodeURIComponent(path)}`),
  info: (timeoutMs = BG) => call<{ version: string; build?: string | null; home: string; sessionsDir: string; authRequired?: boolean }>('/api/info', {}, timeoutMs),
  ovenCheck: () => call<OvenRelease>('/api/oven/update'),
  ovenStatus: () => call<OvenStatus>('/api/oven/status'),
  setOvenAuto: (enabled: boolean) => call<OvenStatus>('/api/oven/auto', { method: 'PUT', body: JSON.stringify({ enabled }) }),
  ovenApply: () => call<{ restarting: boolean; latest: string }>('/api/oven/update', { method: 'POST' }),
  sessions: () => call<SessionSummary[]>('/api/sessions'),
  pins: () => call<string[]>('/api/sessions/pins', {}, BG),
  setPin: (path: string, pinned: boolean) => call<string[]>('/api/sessions/pins', { method: 'PUT', body: JSON.stringify({ path, pinned }) }),
  /** Name a session that is not open (an empty name clears it). An open one is renamed through its own pi. */
  renameSession: (path: string, name: string) => call<void>('/api/sessions/rename', { method: 'POST', body: JSON.stringify({ path, name }) }),
  /** `close`: an open session is closed first (wherever it is open) instead of refused. */
  deleteSession: (path: string, close = false) =>
    call<{ closed?: string[] } | undefined>(`/api/sessions?path=${encodeURIComponent(path)}${close ? '&close=true' : ''}`, { method: 'DELETE' }),
  runtimes: () => call<RuntimeInfo[]>('/api/runtimes', {}, BG),
  openRuntime: (body: { cwd: string; sessionPath?: string }) =>
    call<RuntimeInfo>('/api/runtimes', { method: 'POST', body: JSON.stringify(body) }),
  restartRuntime: (id: string, sessionPath?: string) =>
    call<RuntimeInfo>(`/api/runtimes/${id}/restart`, { method: 'POST', body: JSON.stringify({ sessionPath }) }),
  tasks: (id: string) => call<BgTask[]>(`/api/runtimes/${id}/tasks`, {}, BG),
  about: () => call<About>('/api/about'),
  updates: () => call<UpdateStatus>('/api/update'),
  runUpdate: (target: UpdateTarget) =>
    call<UpdateResult>('/api/update', { method: 'POST', body: JSON.stringify({ target }) }),
  limits: () => call<{ items: LimitWire[]; others?: LimitWire[]; problems?: LimitProblemWire[] }>('/api/limits', {}, BG),
  /** Ask the provider now (the server keeps it to once every 20 s) and get the store back. */
  refreshLimits: () => call<{ items: LimitWire[]; others?: LimitWire[]; problems?: LimitProblemWire[] }>('/api/limits/refresh', { method: 'POST' }, BG * 3), // the server asks every provider
  limitsPoll: () => call<{ enabled: boolean }>('/api/limits/poll'),
  /** provider → model id → the reasoning level its provider recommends (only providers that say). */
  recommendedLevels: () => call<Record<string, Record<string, string>>>('/api/models/recommended'),
  modelPrefs: () => call<ModelPrefs>('/api/models/prefs', {}, BG),
  /** Change models of one provider (`model` and/or `models`) and/or the provider itself: `level` null clears it (its
      provider's recommended level, else pi's), `'pi'` is pi's own; `providerShown` switches the whole provider. */
  updateModelPrefs: (provider: string, change: { model?: string; models?: string[]; level?: ThinkingLevel | 'pi' | null; shown?: boolean; providerShown?: boolean }) =>
    call<ModelPrefs>('/api/models/prefs', { method: 'PUT', body: JSON.stringify({ provider, ...change }) }),
  setLimitsPoll: (enabled: boolean) => call<{ enabled: boolean }>('/api/limits/poll', { method: 'PUT', body: JSON.stringify({ enabled }) }),
  lensSettings: () => call<{ inject: boolean; fromEnv: boolean }>('/api/addons/lens'),
  setLens: (inject: boolean) => call<{ inject: boolean; fromEnv: boolean }>('/api/addons/lens', { method: 'PUT', body: JSON.stringify({ inject }) }),
  claudeCache: () => call<{ enabled: boolean; fromEnv: boolean }>('/api/claude-cache'),
  setClaudeCache: (enabled: boolean) => call<{ enabled: boolean; fromEnv: boolean }>('/api/claude-cache', { method: 'PUT', body: JSON.stringify({ enabled }) }),
  autoCompact: () => call<AutoCompactSettings>('/api/auto-compact'),
  setAutoCompact: (s: AutoCompactSettings) => call<AutoCompactSettings>('/api/auto-compact', { method: 'PUT', body: JSON.stringify(s) }),
  agentsMd: () => call<AgentsMdView>('/api/agents-md'),
  setAgentsMd: (patch: { content?: string; rev?: string; overwrite?: boolean; placement?: AgentsMdPlacement; reinforceCwd?: boolean }) =>
    call<AgentsMdView>('/api/agents-md', { method: 'PUT', body: JSON.stringify(patch) }),
  piCompaction: () => call<PiCompaction>('/api/pi-compaction'),
  setPiCompaction: (keepRecentTokens: number) => call<PiCompaction>('/api/pi-compaction', { method: 'PUT', body: JSON.stringify({ keepRecentTokens }) }),
  resumeSettings: () => call<ResumeSettings>('/api/resume'),
  setResumeSettings: (s: ResumeSettings) => call<ResumeSettings>('/api/resume', { method: 'PUT', body: JSON.stringify(s) }),
  resumeAct: (id: string, action: 'now' | 'stop') =>
    call<void>(`/api/runtimes/${id}/resume`, { method: 'POST', body: JSON.stringify({ action }) }),
  longMode: () => call<LongMode>('/api/retry'),
  setLongMode: (enabled: boolean) =>
    call<LongMode>('/api/retry', { method: 'PUT', body: JSON.stringify({ enabled }) }),
  longAct: (id: string, action: 'now' | 'stop') =>
    call<void>(`/api/runtimes/${id}/retry`, { method: 'POST', body: JSON.stringify({ action }) }),
  async taskOutput(id: string, task: string, tail = 24 * 1024): Promise<{ text: string; total: number }> {
    const res = await request(`/api/runtimes/${id}/tasks/${task}/output?tail=${tail}`, {}, { timeoutMs: BG, allow404: true });
    if (res.status === 404) return { text: '', total: 0 };       // nothing written yet
    return { text: await res.text(), total: Number(res.headers.get('x-total-bytes') ?? 0) };
  },
  closeRuntime: (id: string) => call<void>(`/api/runtimes/${id}`, { method: 'DELETE' }),
  mkdir: (parent: string, name: string) =>
    call<DirListing>('/api/fs/mkdir', { method: 'POST', body: JSON.stringify({ parent, name }) }),
  browse: (path?: string, hidden = false) =>
    call<DirListing>(`/api/fs?${new URLSearchParams({ ...(path ? { path } : {}), hidden: String(hidden) })}`),
  /** An image file's bytes as a blob URL for an `<img>` (which cannot send the token in a header). The caller revokes it. */
  async rawBlobUrl(id: string, path: string, v = 0, signal?: AbortSignal): Promise<string> {
    const q = new URLSearchParams({ path, v: String(v) });
    const res = await request(`/api/runtimes/${id}/files/raw?${q}`, { signal }, { timeoutMs: BG * 2 });
    return URL.createObjectURL(await res.blob());
  },
  /** What changed on the server, for every page: the SSE stream, read with fetch so the token goes in a header. */
  eventsStream(signal: AbortSignal): Promise<Response> {
    const headers = new Headers({ Accept: 'text/event-stream', 'X-Pi-Oven-Lang': currentLang() });
    if (auth.token) headers.set('Authorization', `Bearer ${auth.token}`);
    return fetch(`${serverUrl.value}/api/events`, { headers, signal });
  },
  /** Trade a secret (token or password) for this browser's own session token, and keep that. `null` from the server
      means it asks for nothing. */
  async login(secret: string): Promise<void> {
    const res = await request('/api/login', { method: 'POST', body: JSON.stringify({ secret, device: deviceName() }) }, { noAuth: true, suppressAuthHook: true });
    auth.token = ((await res.json()) as { token: string | null }).token;
  },
  logout: () => call<void>('/api/logout', { method: 'POST' }),
  /** One-use ticket for opening a WebSocket (the browser cannot send a header there). */
  ticket: () => call<{ ticket: string }>('/api/ticket', { method: 'POST' }, 10_000).then((r) => r.ticket),
  authSessions: () => call<{ current: string | null; sessions: AuthSession[] }>('/api/auth/sessions', {}, BG),
  revokeSession: (id: string) => call<void>(`/api/auth/sessions/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  wsUrl(id: string, ticket?: string) {
    const base = new URL(serverUrl.value || location.origin);
    const proto = base.protocol === 'https:' ? 'wss' : 'ws';
    const prefix = serverUrl.value ? base.pathname.replace(/\/+$/, '') : '';
    const q = ticket ? `?ticket=${encodeURIComponent(ticket)}` : '';
    return `${proto}://${base.host}${prefix}/api/runtimes/${encodeURIComponent(id)}/ws${q}`;
  },
};

export interface AccountInfo { id: string; email?: string | null; name?: string | null; plan?: string | null; savedAt: number; limitedUntil?: number | null; current: boolean }
export interface BatonTarget { provider: string; model: string }
export interface AccountsView {
  batonTouch: boolean;
  /** When no account of the provider is left, hand over to another provider (the targets, in order). */
  crossProvider: boolean;
  returnHome: boolean;
  targets: BatonTarget[];
  providers: { provider: string; accounts: AccountInfo[] }[];
  login: { provider: string; state: 'running' | 'done' | 'failed'; lines: string[]; error?: string | null; account?: string | null } | null;
}

export interface AgentDef {
  name: string; description?: string | null; model?: string | null; modelFrom?: 'override' | 'agent' | 'default' | 'cli' | null;
  thinking?: string | null; role?: string | null; kind: 'builtin' | 'user' | 'project' | 'external'; context?: string | null; tools: number; edits: boolean;
}

/** Last-picked new-session model, per-model starting thinking levels (`provider/model` → level or `'pi'`),
    and models/providers hidden from the model menu. */
export interface ModelPrefs { last?: [string, string]; thinking: Record<string, ThinkingLevel | 'pi'>; hidden: string[]; hiddenProviders: string[] }

export interface UsageRow { provider: string; model: string; requests: number; input: number; output: number; cacheRead: number; cacheWrite: number; cost: number }
export interface UsageStats { since: string | null; files: number; days: { day: string; rows: UsageRow[] }[] }
