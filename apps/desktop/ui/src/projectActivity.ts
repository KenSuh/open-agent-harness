// 한국어: 최근 프로젝트·프로젝트 활동(리스·게이트·세션 영향) 계약과 응답 검증기 — 형식이 다른 응답은 화면에 쓰지 않는다.
import type { ErrorDto } from "./contract";

/** One native-remembered project: a stable ID and the folder core registered. The client never sends a path back. */
export interface RecentProjectDto {
  readonly id: string;
  readonly root: string;
}

export interface OpenRecentReq {
  readonly id: string;
}

export type SessionState = "active" | "expired";
/**
 * `running`: an approved CLI check of this gate is in progress now. `stale`: its evidence is older than the work.
 * `missing-evidence`: checked with no evidence. `abandoned`: explicitly skipped with a recorded reason, never a pass.
 * `invalid`: the ledger entry cannot be parsed, which is not the same as an unreadable ledger (`unavailable`).
 */
export type GateState = "passed" | "failed" | "pending" | "landing" | "running" | "unavailable" | "stale" | "missing-evidence" | "abandoned" | "invalid";
export type ImpactEdgeBinding = "pin" | "exec" | "link" | "mention";

/** One work lease: who holds which scope, until when, and the overlaps an agent already decided. */
export interface SessionRow {
  readonly id: string;
  readonly task: string;
  readonly agent: string;
  readonly worktree: string;
  readonly branch: string | null;
  readonly created_at: string;
  readonly expires_at: string;
  readonly state: SessionState;
  readonly scope: readonly string[];
  readonly overlaps: readonly string[];
  /** `false` when the lease's worktree is gone or no longer registered; the lease keeps its own state. */
  readonly worktree_available: boolean;
}

/** One evidence gate of a ledger; `session_id` is set only when the ledger records which session ran it. */
export interface GateRow {
  readonly id: string;
  readonly title: string;
  readonly ledger: string;
  readonly session_id: string | null;
  readonly state: GateState;
  readonly evidence: string | null;
}

export interface ActivitySnapshotDto {
  readonly kind: "snapshot";
  readonly project_id: string;
  readonly state: "ready" | "unavailable";
  readonly reason: string | null;
  readonly sessions: readonly SessionRow[];
  readonly gates: readonly GateRow[];
  readonly truncated: boolean;
}

export interface ImpactEdge {
  readonly from: string;
  readonly to: string;
  readonly binding: ImpactEdgeBinding;
}

export interface ActivityImpactDto {
  readonly kind: "impact";
  readonly project_id: string;
  readonly session_id: string;
  readonly state: "ready" | "stale" | "unavailable";
  readonly reason: string | null;
  readonly checkout: string | null;
  readonly changed: readonly string[];
  readonly first: readonly ImpactEdge[];
  readonly second: readonly ImpactEdge[];
  readonly truncated: boolean;
}

export type ActivityInput = { kind: "snapshot" } | { kind: "impact"; session_id: string; secondary: boolean };

/** The one argument `req` of `project_activity`. */
export interface ProjectActivityReq {
  readonly project_id: string;
  readonly input: ActivityInput;
}

/** The one argument `req` of `project_release_lease`. */
export interface ReleaseLeaseReq {
  readonly project_id: string;
  readonly session_id: string;
  readonly task: string;
}

export type ProjectActivityDto = ActivitySnapshotDto | ActivityImpactDto;

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const isText = (value: unknown): value is string => typeof value === "string";
const isNullableText = (value: unknown): value is string | null => value === null || isText(value);
const isTexts = (value: unknown): value is string[] => Array.isArray(value) && value.every(isText);
const oneOf = <T extends string>(value: unknown, options: readonly T[]): value is T =>
  isText(value) && (options as readonly string[]).includes(value);

const SESSION_STATES = ["active", "expired"] as const;
const GATE_STATES = ["passed", "failed", "pending", "landing", "running", "unavailable", "stale", "missing-evidence", "abandoned", "invalid"] as const;
const BINDINGS = ["pin", "exec", "link", "mention"] as const;

export function parseRecentProjects(raw: unknown): RecentProjectDto[] | null {
  if (!Array.isArray(raw)) return null;
  const out: RecentProjectDto[] = [];
  for (const item of raw) {
    if (!isRecord(item) || !isText(item.id) || !isText(item.root) || item.id === "") return null;
    out.push({ id: item.id, root: item.root });
  }
  return out;
}

function sessionOf(value: unknown): SessionRow | null {
  if (!isRecord(value)) return null;
  const { id, task, agent, worktree, branch, created_at, expires_at, state, scope, overlaps, worktree_available } = value;
  if (![id, task, agent, worktree, created_at, expires_at].every(isText) || !isNullableText(branch)) return null;
  if (!oneOf(state, SESSION_STATES) || !isTexts(scope) || !isTexts(overlaps) || typeof worktree_available !== "boolean") return null;
  return {
    id: id as string, task: task as string, agent: agent as string, worktree: worktree as string, branch,
    created_at: created_at as string, expires_at: expires_at as string, state, scope, overlaps, worktree_available,
  };
}

function gateOf(value: unknown): GateRow | null {
  if (!isRecord(value)) return null;
  const { id, title, ledger, session_id, state, evidence } = value;
  if (!isText(id) || !isText(title) || !isText(ledger) || !isNullableText(session_id) || !isNullableText(evidence)) return null;
  if (!oneOf(state, GATE_STATES)) return null;
  return { id, title, ledger, session_id, state, evidence };
}

function edgesOf(value: unknown): ImpactEdge[] | null {
  if (!Array.isArray(value)) return null;
  const out: ImpactEdge[] = [];
  for (const edge of value) {
    if (!isRecord(edge) || !isText(edge.from) || !isText(edge.to) || !oneOf(edge.binding, BINDINGS)) return null;
    out.push({ from: edge.from, to: edge.to, binding: edge.binding });
  }
  return out;
}

/** The only way an activity answer reaches the screen: every field present with its type, else `null`. */
export function parseProjectActivity(raw: unknown): ProjectActivityDto | null {
  if (!isRecord(raw) || !isText(raw.project_id) || typeof raw.truncated !== "boolean" || !isNullableText(raw.reason)) return null;
  if (raw.kind === "snapshot") {
    if (!oneOf(raw.state, ["ready", "unavailable"] as const)) return null;
    if (!Array.isArray(raw.sessions) || !Array.isArray(raw.gates)) return null;
    const sessions = raw.sessions.map(sessionOf);
    const gates = raw.gates.map(gateOf);
    if (sessions.some((s) => s === null) || gates.some((g) => g === null)) return null;
    return {
      kind: "snapshot", project_id: raw.project_id, state: raw.state, reason: raw.reason,
      sessions: sessions as SessionRow[], gates: gates as GateRow[], truncated: raw.truncated,
    };
  }
  if (raw.kind === "impact") {
    if (!isText(raw.session_id) || !oneOf(raw.state, ["ready", "stale", "unavailable"] as const)) return null;
    if (!isNullableText(raw.checkout) || !isTexts(raw.changed)) return null;
    const first = edgesOf(raw.first);
    const second = edgesOf(raw.second);
    if (!first || !second) return null;
    return {
      kind: "impact", project_id: raw.project_id, session_id: raw.session_id, state: raw.state, reason: raw.reason,
      checkout: raw.checkout, changed: raw.changed, first, second, truncated: raw.truncated,
    };
  }
  return null;
}

/** A reply that failed its checks: nothing of it is shown. */
export const badReply = (): ErrorDto => ({
  code: "UI_REPLY_INVALID",
  message: "OAH could not read this answer, so it is not shown.",
  hint: null,
});
