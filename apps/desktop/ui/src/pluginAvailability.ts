// 한국어: 붙여 넣은 플러그인 저장소의 에이전트별 확인 결과 저장소 — 매니페스트는 후보일 뿐이고, 읽기 전용 pluginsDiscover 로 정확한 저장소를 확인한 답만 선택지가 되며, 답은 사용자가 낸 저장소 목록 하나·프로젝트·에이전트별로 보관하고 늦게 온 옛 답은 버린다.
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
  /** Checks the agents that have no entry for this listing and project yet, at most {@link PARALLEL_CHECKS} at once. */
  verify(transport: Transport, listing: Listing, project: string | null, agents: readonly AgentId[]): void;
  /** Checks one agent again on an explicit request (Check again, Read again, the re-read after an install), unless it is already being checked. */
  check(transport: Transport, listing: Listing, project: string | null, agent: AgentId): void;
}

const keyOf = (project: string | null, agent: AgentId) => JSON.stringify([project, agent]);

/**
 * One store per window. Answers hang off the listing object they were asked for, so a replaced listing takes its answers
 * with it and the store holds no more than the listings still referenced.
 */
export function createPluginAvailabilityStore(): PluginAvailabilityStore {
  const listings = new WeakMap<Listing, Map<string, AgentCheck>>();
  const listeners = new Set<() => void>();
  let seq = 0;
  let version = 0;
  const entriesOf = (listing: Listing): Map<string, AgentCheck> => {
    let entries = listings.get(listing);
    if (entries === undefined) {
      entries = new Map();
      listings.set(listing, entries);
    }
    return entries;
  };
  const changed = () => {
    version += 1;
    for (const listener of listeners) listener();
  };
  /** Marks one check as running and returns its number. */
  const begin = (entries: Map<string, AgentCheck>, key: string): number => {
    const mine = ++seq;
    entries.set(key, { status: "checking", seq: mine });
    return mine;
  };
  /** Asks the agent for the listing's exact repository; the answer lands only while it is still the newest check of its key. */
  const run = async (transport: Transport, listing: Listing, project: string | null, agent: AgentId, mine: number) => {
    const entries = entriesOf(listing);
    const key = keyOf(project, agent);
    if (entries.get(key)?.seq !== mine) return;
    let next: AgentCheck;
    try {
      const value = await transport.pluginsDiscover({ agent, query: "", repository: listing.repo });
      next = { status: "answered", seq: mine, value, readAt: Date.now() };
    } catch (error) {
      next = { status: "failed", seq: mine, error: toErrorDto(error) };
    }
    if (entries.get(key)?.seq !== mine) return;
    entries.set(key, next);
    changed();
  };
  return {
    get: (listing, project, agent) => listings.get(listing)?.get(keyOf(project, agent)),
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    version: () => version,
    verify(transport, listing, project, agents) {
      const entries = entriesOf(listing);
      const queue = agents
        .filter((agent) => !entries.has(keyOf(project, agent)))
        .map((agent) => ({ agent, mine: begin(entries, keyOf(project, agent)) }));
      if (queue.length === 0) return;
      changed();
      const worker = async () => {
        for (let item = queue.shift(); item !== undefined; item = queue.shift()) {
          await run(transport, listing, project, item.agent, item.mine);
        }
      };
      const workers = Math.min(PARALLEL_CHECKS, queue.length);
      for (let n = 0; n < workers; n += 1) void worker();
    },
    check(transport, listing, project, agent) {
      const entries = entriesOf(listing);
      const key = keyOf(project, agent);
      if (entries.get(key)?.status === "checking") return;
      const mine = begin(entries, key);
      changed();
      void run(transport, listing, project, agent, mine);
    },
  };
}

/** Re-renders the caller whenever a check starts or lands. */
export function usePluginAvailability(store: PluginAvailabilityStore): void {
  useSyncExternalStore(store.subscribe, store.version);
}
