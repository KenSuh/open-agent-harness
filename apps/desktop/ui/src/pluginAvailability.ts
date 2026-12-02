// 한국어: 붙여 넣은 플러그인 저장소의 에이전트별 확인 결과 저장소 — 매니페스트는 후보일 뿐이고, 읽기 전용 pluginsDiscover 로 정확한 저장소를 확인한 답만 선택지가 되며, 답은 사용자가 낸 저장소 목록 하나·프로젝트·에이전트별로 보관하고 늦게 온 옛 답은 버린다. 동시 확인은 창 전체에서 네 개까지이고, 어느 화면의 플러그인 작업이든 끝나면 그보다 먼저 시작한 같은 에이전트의 일반 검색·설치 목록과 저장소 답(저장소를 알면 그 저장소만)은 무효다.
import { useSyncExternalStore } from "react";
import type { AgentId, AgentStatusDto, ErrorDto, SkillCandidatesDto } from "./contract";
import type { PluginDto, PluginListDto } from "./pluginContract";
import { toErrorDto, type Transport } from "./transport/types";

/**
 * A repository-scoped row that leads somewhere: the agent already has this exact source installed, or the agent offers an
 * install of it with a revision core can bind the write to. Identity comes only from the agent's answer for the exact
 * repository, never from a manifest, a display name or a general catalog result.
 */
export function offersPlugin(plugin: PluginDto): boolean {
  if (plugin.installation === "installed") return true;
  return plugin.installation === undefined && typeof plugin.revision === "string" && plugin.revision !== "" && plugin.actions.includes("install");
}

/** Whether one exact-repository answer holds at least one row that leads somewhere. The choice and the result page share it. */
export function offersRepository(list: PluginListDto): boolean {
  return list.status === "ready" && list.plugins.some(offersPlugin);
}

/** One agent's check of one repository listing under one project. `seq` lets only the newest check of that key land. */
export type AgentCheck =
  | { readonly status: "checking"; readonly seq: number }
  | { readonly status: "answered"; readonly seq: number; readonly value: PluginListDto; readonly readAt: number }
  | { readonly status: "failed"; readonly seq: number; readonly error: ErrorDto };

/** What a check means for the choice step: a verified choice, still checking, a real failure to retry, or nothing to offer. */
export type Availability = "verified" | "checking" | "failed" | "none";

/**
 * Only agents the roster does not report as missing are checked, so an `unavailable` answer means the agent could not be
 * asked this time: like an error or a refused call, it is a failure to retry, not an empty answer. An empty `ready` list
 * and `unsupported` are genuine answers and offer nothing.
 */
export function availability(check: AgentCheck | undefined): Availability {
  if (check === undefined || check.status === "checking") return "checking";
  if (check.status === "failed") return "failed";
  if (check.value.status === "error" || check.value.status === "unavailable") return "failed";
  return offersRepository(check.value) ? "verified" : "none";
}

/** At most this many exact-repository checks run at once; there are at most seven agents to check. */
export const PARALLEL_CHECKS = 4;

/** The manifest agents worth asking: an agent the roster reports as not installed is left out, with neither a choice nor an error. */
export function checkCandidates(pluginAgents: readonly AgentId[] | undefined, agents: readonly AgentStatusDto[] | null): AgentId[] {
  return (pluginAgents ?? []).filter((id) => !(agents?.some((agent) => agent.id === id && !agent.installed) ?? false));
}

/**
 * The listing is the repository read the person submitted (`discovery.found`): each new submission, even of the same
 * repository, is checked afresh, while re-renders, the Skill/Plugin tabs and leaving the page reuse its answers.
 */
export type Listing = SkillCandidatesDto;

export interface PluginAvailabilityStore {
  get(listing: Listing, project: string | null, agent: AgentId): AgentCheck | undefined;
  subscribe(listener: () => void): () => void;
  /** Changes whenever an entry changes, for `useSyncExternalStore`. */
  version(): number;
  /** Checks the agents that have no entry for this listing and project yet. */
  verify(transport: Transport, listing: Listing, project: string | null, agents: readonly AgentId[]): void;
  /** Checks one agent again on an explicit request (Check again, Read again, the re-read after an install), unless it is already being checked. */
  check(transport: Transport, listing: Listing, project: string | null, agent: AgentId): void;
  /**
   * The listing and project the window shows now. Calls still waiting for a slot for anything else are never made: a
   * replaced listing is not read, and a call asked under one project never runs while another is open.
   */
  show(listing: Listing | null, project: string | null): void;
  /**
   * The one notification of a plugin action that settled on any screen, whatever it answered: every read of that agent
   * begun before now stops counting. Exact-repository answers of that repository stop counting, or all of the agent's
   * when the action named none. Other agents' answers stay. Nothing is read here; a view that still shows them asks again.
   */
  settled(agent: AgentId, repository: string | null): void;
  /** Taken when a search or list read starts; pass it to {@link PluginAvailabilityStore.current} before using the read. */
  stamp(): number;
  /** The number current when the agent's last action settled; it changes with each one. */
  actedAt(agent: AgentId): number;
  /** Whether a search or list read begun at `stamp` still counts for the agent. */
  current(agent: AgentId, stamp: number): boolean;
}

interface Call {
  readonly transport: Transport;
  readonly listing: Listing;
  readonly project: string | null;
  readonly agent: AgentId;
  readonly seq: number;
}

const keyOf = (project: string | null, agent: AgentId) => JSON.stringify([project, agent]);

/**
 * One store per window, and one queue: at most {@link PARALLEL_CHECKS} native checks run at once across all listings.
 * Answers hang off the listing object they were asked for, so a replaced listing takes its answers with it and the store
 * holds no more than the listings still referenced.
 */
export function createPluginAvailabilityStore(): PluginAvailabilityStore {
  const listings = new WeakMap<Listing, Map<string, AgentCheck>>();
  /** The number current when the last action of an agent settled. */
  const acted = new Map<AgentId, number>();
  /** The same per repository, with a null repository for an action that named none; older exact checks do not count. */
  const writes = new Map<string, number>();
  const listeners = new Set<() => void>();
  let queue: Call[] = [];
  let running = 0;
  let seq = 0;
  let version = 0;
  const writeKey = (agent: AgentId, repository: string | null) => JSON.stringify([agent, repository?.toLowerCase() ?? null]);
  const writtenAt = (agent: AgentId, repository: string) => Math.max(writes.get(writeKey(agent, repository)) ?? 0, writes.get(writeKey(agent, null)) ?? 0);
  const actedAt = (agent: AgentId) => acted.get(agent) ?? 0;
  const get = (listing: Listing, project: string | null, agent: AgentId): AgentCheck | undefined => {
    const entry = listings.get(listing)?.get(keyOf(project, agent));
    return entry !== undefined && entry.seq > writtenAt(agent, listing.repo) ? entry : undefined;
  };
  const changed = () => {
    version += 1;
    for (const listener of listeners) listener();
  };
  /** Marks one check as pending and puts its call in line. */
  const enqueue = (transport: Transport, listing: Listing, project: string | null, agent: AgentId) => {
    let entries = listings.get(listing);
    if (entries === undefined) {
      entries = new Map();
      listings.set(listing, entries);
    }
    const mine = ++seq;
    entries.set(keyOf(project, agent), { status: "checking", seq: mine });
    queue.push({ transport, listing, project, agent, seq: mine });
  };
  const isNewest = (call: Call) => get(call.listing, call.project, call.agent)?.seq === call.seq;
  /** Asks the agent for the listing's exact repository; the answer lands only while it is still the newest check of its key. */
  const run = async (call: Call) => {
    let next: AgentCheck;
    try {
      const value = await call.transport.pluginsDiscover({ agent: call.agent, query: "", repository: call.listing.repo });
      next = { status: "answered", seq: call.seq, value, readAt: Date.now() };
    } catch (error) {
      next = { status: "failed", seq: call.seq, error: toErrorDto(error) };
    }
    if (!isNewest(call)) return;
    listings.get(call.listing)?.set(keyOf(call.project, call.agent), next);
    changed();
  };
  /** Starts waiting calls while slots are free; a call that no longer counts takes no slot. */
  const pump = () => {
    while (running < PARALLEL_CHECKS) {
      const call = queue.shift();
      if (call === undefined) return;
      if (!isNewest(call)) continue;
      running += 1;
      void run(call).finally(() => {
        running -= 1;
        pump();
      });
    }
  };
  return {
    get,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    version: () => version,
    verify(transport, listing, project, agents) {
      const missing = agents.filter((agent) => get(listing, project, agent) === undefined);
      if (missing.length === 0) return;
      for (const agent of missing) enqueue(transport, listing, project, agent);
      changed();
      pump();
    },
    check(transport, listing, project, agent) {
      if (get(listing, project, agent)?.status === "checking") return;
      enqueue(transport, listing, project, agent);
      changed();
      pump();
    },
    show(listing, project) {
      const waiting = queue.length;
      queue = queue.filter((call) => {
        if (call.listing === listing && call.project === project) return true;
        // The entry goes with its call, so showing this listing and project again checks afresh.
        if (isNewest(call)) listings.get(call.listing)?.delete(keyOf(call.project, call.agent));
        return false;
      });
      if (queue.length !== waiting) changed();
    },
    settled(agent, repository) {
      const at = ++seq;
      acted.set(agent, at);
      writes.set(writeKey(agent, repository), at);
      changed();
    },
    stamp: () => ++seq,
    actedAt,
    current: (agent, stamp) => stamp > actedAt(agent),
  };
}

/** Re-renders the caller whenever a check starts, lands or stops counting, and returns the store's version. */
export function usePluginAvailability(store: PluginAvailabilityStore): number {
  return useSyncExternalStore(store.subscribe, store.version);
}
