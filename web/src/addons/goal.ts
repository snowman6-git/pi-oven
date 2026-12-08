// Add-on for `@narumitw/pi-goal`: autonomous goal loop running via `/goal`.
// State is persisted by the package as `goal-state` custom entries on the session branch and updated
// live via `setStatus("goal", ...)`. Only active when `goal` is present in `get_commands`.

export type GoalStatus = 'active' | 'paused' | 'blocked' | 'usage_limited' | 'budget_limited' | 'complete';
export type SafetyPauseCause = 'continuation_limit' | 'no_progress';

export interface GoalWait {
  reason: string;
  resumeAt?: number;
}

export interface GoalState {
  id: string;
  text: string;
  status: GoalStatus;
  iteration: number;
  tokensUsed: number;
  tokenBudget?: number;
  timeUsedSeconds: number;
  automaticModelTurns: number;
  startedAt: number;
  updatedAt: number;
  safetyPauseCause?: SafetyPauseCause;
  waiting?: GoalWait;
}

export const COMMAND = 'goal';
export const STATUS_KEY = 'goal';
export const STATE_ENTRY = 'goal-state';
export const TOOLS = new Set(['goal_complete', 'goal_blocked', 'goal_wait']);

const STATUSES = new Set<GoalStatus>(['active', 'paused', 'blocked', 'usage_limited', 'budget_limited', 'complete']);

/** Parse the latest `goal-state` custom entry saved by pi-goal (`{ goal: ActiveGoal | null }`). */
export function fromState(data: unknown): GoalState | null {
  if (!data || typeof data !== 'object') return null;
  const g = (data as { goal?: unknown }).goal;
  if (!g || typeof g !== 'object') return null;
  const x = g as Record<string, unknown>;
  if (typeof x.id !== 'string' || typeof x.status !== 'string' || !STATUSES.has(x.status as GoalStatus)) return null;

  let waiting: GoalWait | undefined;
  if (x.waiting && typeof x.waiting === 'object') {
    const w = x.waiting as Record<string, unknown>;
    if (typeof w.reason === 'string' && w.reason.trim()) {
      waiting = {
        reason: w.reason.trim(),
        resumeAt: typeof w.resumeAt === 'number' && Number.isFinite(w.resumeAt) ? w.resumeAt : undefined,
      };
    }
  }

  return {
    id: x.id,
    text: typeof x.text === 'string' ? x.text : '',
    status: x.status as GoalStatus,
    iteration: typeof x.iteration === 'number' ? x.iteration : 0,
    tokensUsed: typeof x.tokensUsed === 'number' ? x.tokensUsed : 0,
    tokenBudget: typeof x.tokenBudget === 'number' && x.tokenBudget > 0 ? x.tokenBudget : undefined,
    timeUsedSeconds: typeof x.timeUsedSeconds === 'number' ? x.timeUsedSeconds : 0,
    automaticModelTurns: typeof x.automaticModelTurns === 'number' ? x.automaticModelTurns : 0,
    startedAt: typeof x.startedAt === 'number' ? x.startedAt : 0,
    updatedAt: typeof x.updatedAt === 'number' ? x.updatedAt : 0,
    safetyPauseCause:
      x.safetyPauseCause === 'continuation_limit' || x.safetyPauseCause === 'no_progress' ? x.safetyPauseCause : undefined,
    waiting,
  };
}

/** True while pi-goal is still autonomously working toward the goal (not paused/complete/blocked). */
export function isGoalGoing(g: GoalState | null): boolean {
  return !!g && g.status === 'active';
}
