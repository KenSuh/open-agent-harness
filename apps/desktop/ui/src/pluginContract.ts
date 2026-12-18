// 한국어: 플러그인 목록·검색·적용과 GitHub 오늘의 인기 저장소 순위의 전송 계약 — Rust 쪽 snake_case 필드를 그대로 따르고 모르는 값은 null 로 둔다.
import type { AgentId, CustomLabelDto, UsageStatsDto } from "./contract";

/** What OAH may ask an agent to do with one plugin, through that agent's own supported mechanism. */
export type PluginAction = "install" | "enable" | "disable" | "update" | "remove";

/** One plugin an agent reports, installed or found in its catalog. `null` means the agent did not say. */
export interface PluginDto {
  readonly id: string;
  readonly name: string;
  readonly source: string | null;
  readonly version: string | null;
  readonly scope: string | null;
  /** Whether the agent has the plugin turned on; `null` when the agent does not report it. */
  readonly enabled: boolean | null;
  readonly description: string | null;
  readonly actions: readonly PluginAction[];
  /** Binds the shown row to an action, so an action never applies to a row that changed since it was read. Core refuses a write without it. */
  readonly revision?: string | null;
  /**
   * `configured`: the agent's settings name the plugin, but whether it is installed is not known (passive OpenCode rows).
   * `installed`: in a repository-scoped search, the agent already has this exact source installed. Absent for ordinary rows.
   */
  readonly installation?: "configured" | "installed";
  readonly meta_key?: string | null;
  readonly summary?: string | null;
  readonly labels?: readonly CustomLabelDto[];
  readonly usage?: UsageStatsDto | null;
}

/**
 * The answer of one read: `ready` with its plugins (an empty list means none were found), `unsupported` when OAH
 * has no verified way to read this agent's plugins, `unavailable` when the agent cannot be asked right now (not
 * installed, say), `error` when the read failed.
 */
export type PluginListStatus = "ready" | "unsupported" | "unavailable" | "error";

export interface PluginListDto {
  readonly status: PluginListStatus;
  readonly message: string | null;
  readonly plugins: readonly PluginDto[];
}

export interface PluginsInstalledReq {
  readonly agent: AgentId;
}

export interface PluginsDiscoverReq {
  readonly agent: AgentId;
  readonly query: string;
  /** Canonical `owner/repo` of a pasted GitHub link: search that exact verified source instead of a name. Absent or `null` for a regular search. */
  readonly repository?: string | null;
}

export interface PluginApplyReq {
  readonly agent: AgentId;
  readonly id: string;
  readonly action: PluginAction;
  readonly revision: string | null;
  /** Set when the install comes from a repository link; core checks the row's actual source against it again. Left out for every other action. */
  readonly repository?: string | null;
}

export type PluginApplyStatus = "applied" | "unchanged" | "unsupported" | "unavailable" | "error";

export interface PluginApplyDto {
  readonly status: PluginApplyStatus;
  readonly message: string | null;
}

/** One row of GitHub's public daily trending list, in upstream order. */
export interface RepositoryDto {
  readonly rank: number;
  /** `owner/name`. */
  readonly full_name: string;
  readonly description: string | null;
  readonly language: string | null;
  readonly stars_today: number | null;
}

/**
 * `live`: read from GitHub just now. `stale`: GitHub could not be read, and these are the rows of the last
 * successful read. `unavailable`: no rows to show. `fetched_at_ms` is when the rows were read from GitHub.
 */
export interface GithubTrendingDto {
  readonly status: "live" | "stale" | "unavailable";
  readonly fetched_at_ms: number | null;
  /** When the next automatic read is due, in epoch milliseconds; `null` when core names no time. */
  readonly next_refresh_at_ms: number | null;
  readonly message: string | null;
  readonly repositories: readonly RepositoryDto[];
}

/** `force_refresh` is `true` only for the visible refresh or retry button; opening and automatic reads send `false`. */
export interface GithubTrendingReq {
  readonly force_refresh: boolean;
}

export interface OpenGithubRepositoryReq {
  readonly full_name: string;
}
