// 한국어: 에이전트 카드의 요청 결과 저장소 — 기능 확인·업데이트 확인·설치·모델 선택을 에이전트별로 따로 보관해 다른 에이전트 카드에 섞이지 않게 하고, 늦게 온 옛 답은 버린다.
import { useEffect, useLayoutEffect, useSyncExternalStore } from "react";
import type {
  AgentId,
  AgentMaintenanceReq,
  AgentMaintenanceResult,
  AgentStatusDto,
  AgentsProbeReq,
  Capabilities,
  CapabilityCheckResult,
  ErrorDto,
  TaskEvent,
} from "./contract";
import { toErrorDto, type Transport } from "./transport/types";

/** The capability rows, in the order the card lists them. */
export const CAPABILITY_KEYS: ReadonlyArray<keyof Capabilities> = [
  "detect", "sign_in", "skills_link", "native_switch", "model_read", "model_write", "hook_prompt", "pack_update",
];

/** One request's life: not asked, running (with the number that lets only the newest answer land), answered or refused. */
export type Pending<T> =
  | { status: "idle" }
  | { status: "running"; seq: number }
  | { status: "answered"; value: T }
  | { status: "error"; error: ErrorDto };

/** What the last on-demand check of one capability row says. */
export type RowCheck =
  | { status: "running" }
  | { status: "answered"; result: CapabilityCheckResult; checkedAt: string }
  /** The check finished, but its answer had no result for this row. Nothing is assumed. */
  | { status: "no-result"; checkedAt: string }
  | { status: "error"; error: ErrorDto }
  | { status: "cancelled" };

export type InstallVerification =
  | { status: "running" | "missing" | "failed" }
  | { status: "found"; version: AgentStatusDto["version"] };

export interface AgentWork {
  checks: Partial<Record<keyof Capabilities, RowCheck>>;
  /** The installation (version and place) the answers in `checks` were found on; `null` before any answer. */
  checksFor: string | null;
  /** The installation the automatic checks of this window last ran for, so they run once per installation. */
  automaticFor: string | null;
  /**
   * The automatic check in progress for this agent, beside any check a person asked for: its rows without an answer
   * say they are being checked, and it never makes the Check buttons wait.
   */
  automatic: { seq: number; keys: (keyof Capabilities)[] } | null;
  /**
   * Automatic checks that an installation change took from this agent while core may still run them. Core refuses a
   * new check under the same task key until they end, so their end is what lets the new installation be checked.
   */
  replaced: number[];
  /**
   * The installation whose automatic check core refused as busy while the replaced checks `seqs` still ran. When they
   * have ended it is checked once more, on the next list that settles.
   */
  blockedBy: { for: string; seqs: number[] } | null;
  /**
   * The installation an install or update replaced. While the list still describes it, its results are old: the rows
   * say they are being checked again instead of showing them.
   */
  refreshingFrom: string | null;
  /**
   * The installation, or its absence, that the last settled answer naming this agent described; `null` before one. An
   * answer that leaves the agent out says nothing.
   */
  seen: string | null;
  /**
   * The window's agent list shows an accepted check answer as this agent's entry, and no list read has landed since:
   * the entry is what the check found, not yet read back.
   */
  unread: boolean;
  /** The check run in progress for this agent; one at a time per agent. */
  checkRun: { seq: number; keys: (keyof Capabilities)[] } | null;
  /** The rows of the latest check run, for the card's announcement. */
  lastRun: { keys: (keyof Capabilities)[]; done: boolean } | null;
  update: Pending<AgentMaintenanceResult>;
  updateFor: string | null;
  operation: { action: "install" | "update"; state: Pending<AgentMaintenanceResult>; verification: InstallVerification | null } | null;
  models: Pending<AgentMaintenanceResult>;
  /** The model the person picked in the list; empty until they pick one. Picking saves nothing. */
  selection: string;
  save: { model: string; state: Pending<AgentMaintenanceResult> } | null;
}

const EMPTY: AgentWork = {
  checks: {},
  checksFor: null,
  automaticFor: null,
  automatic: null,
  replaced: [],
  blockedBy: null,
  refreshingFrom: null,
  seen: null,
  unread: false,
  checkRun: null,
  lastRun: null,
  update: { status: "idle" },
  updateFor: null,
  operation: null,
  models: { status: "idle" },
  selection: "",
  save: null,
};

export interface AgentWorkStore {
  get(id: AgentId): AgentWork;
  subscribe(listener: () => void): () => void;
  update(id: AgentId, change: (work: AgentWork) => AgentWork): void;
  nextSeq(): number;
  /** Hands an accepted check answer that changed the observed installation to the window's agent list. */
  answered(agent: AgentStatusDto): void;
  /** The window's agent list takes such answers here; one taker at a time. */
  onAnswered(take: (agent: AgentStatusDto) => void): () => void;
}

/** One store per window. Every entry is keyed by the agent a request named, so an answer only ever lands on its own card. */
export function createAgentWorkStore(): AgentWorkStore {
  const work = new Map<AgentId, AgentWork>();
  const listeners = new Set<() => void>();
  let seq = 0;
  let taker: ((agent: AgentStatusDto) => void) | null = null;
  return {
    get: (id) => work.get(id) ?? EMPTY,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    update(id, change) {
      work.set(id, change(work.get(id) ?? EMPTY));
      for (const listener of listeners) listener();
    },
    nextSeq: () => ++seq,
    answered: (agent) => taker?.(agent),
    onAnswered(take) {
      taker = take;
      return () => {
        if (taker === take) taker = null;
      };
    },
  };
}

export function useAgentWork(store: AgentWorkStore, id: AgentId): AgentWork {
  return useSyncExternalStore(store.subscribe, () => store.get(id));
}

/**
 * What an installation that was replaced or removed takes with it: every answer found on it, and every check still
 * running on it, whose late answer is then refused.
 */
function forgetInstallation(work: AgentWork): AgentWork {
  return {
    ...work,
    checks: {},
    checksFor: null,
    automaticFor: null,
    automatic: null,
    replaced: work.automatic ? [...work.replaced, work.automatic.seq] : work.replaced,
    blockedBy: null,
    checkRun: null,
    lastRun: null,
    update: EMPTY.update,
    updateFor: null,
  };
}

/**
 * Takes in the installation a settled answer describes for one agent. When it is not the one described last, because
 * the agent was removed, returned, moved or changed version, every check in flight loses the agent and only answers
 * already found on this installation stay. While it stays the same nothing is dropped, also for a missing agent.
 */
export function observeInstallation(store: AgentWorkStore, agent: AgentStatusDto): boolean {
  const seen = installationKey(agent);
  const before = store.get(agent.id).seen;
  if (before === seen) return false;
  store.update(agent.id, (work) => {
    if (before === null) return { ...work, seen };
    // A card may already have asked about updates of this installation; that request stays its own.
    const asked = work.updateFor === seen ? { update: work.update, updateFor: seen } : {};
    const next = { ...forgetInstallation(work), ...asked, seen };
    if (work.checksFor !== seen) return next;
    const checks = Object.fromEntries(Object.entries(work.checks).filter(([, check]) => check?.status !== "running"));
    return { ...next, checks, checksFor: seen, lastRun: work.lastRun?.done ? work.lastRun : null };
  });
  return true;
}

/**
 * Takes in an accepted check answer about one agent. When it describes another installation than the last one
 * observed, the window's agent list shows that answer for the agent until its next read lands, so every view names
 * the installation the check found, also when that read fails.
 */
function observeAnswer(store: AgentWorkStore, agent: AgentStatusDto): void {
  if (!observeInstallation(store, agent)) return;
  store.update(agent.id, (work) => ({ ...work, unread: true }));
  store.answered(agent);
}

/**
 * Observes every agent of each list read once, as it settles, whatever page is shown. Mounted for the window's life;
 * a layout effect, so the pages' automatic checks of the same list run after it. A list is never observed again:
 * once a check's own answer has described a newer installation, the list read before it stays behind.
 */
export function useObservedInstallations(
  store: AgentWorkStore,
  agents: { status: string; value?: readonly AgentStatusDto[]; answered?: readonly AgentId[] },
): void {
  const list = agents.status === "ready" ? agents.value ?? null : null;
  const answered = agents.status === "ready" ? agents.answered : undefined;
  useLayoutEffect(() => {
    for (const agent of list ?? []) {
      observeInstallation(store, agent);
      // An entry this list read itself is read back.
      if (!answered?.includes(agent.id) && store.get(agent.id).unread) {
        store.update(agent.id, (work) => ({ ...work, unread: false }));
      }
    }
  }, [store, list, answered]);
}

/**
 * Runs the on-demand check of `keys` for one agent through the agents probe: that agent only, no focus probe, sign-in
 * left at core's default. Each row shows its own answer; a row the answer leaves out says so. `onDone` re-reads the list.
 */
export async function runCapabilityChecks(
  store: AgentWorkStore,
  transport: Transport,
  agent: AgentId,
  keys: (keyof Capabilities)[],
  onDone: () => void,
): Promise<void> {
  if (store.get(agent).checkRun || keys.length === 0) return;
  const seq = store.nextSeq();
  // The one way this run writes: rows, the installation they speak for and completion land together, or not at all
  // once a newer run or installation has taken the agent. Says whether the write was accepted.
  const mark = (row: (key: keyof Capabilities) => RowCheck, finished: boolean, found?: AgentStatusDto): boolean => {
    let accepted = false;
    store.update(agent, (work) => {
      if (work.checkRun?.seq !== seq) return work;
      accepted = true;
      const next = found ? installationKey(found) : work.checksFor;
      // Answers kept from another installation are dropped: only this run's rows speak for the one it found.
      const checks = work.checksFor === null || work.checksFor === next ? { ...work.checks } : {};
      for (const key of keys) checks[key] = row(key);
      return { ...work, checks, checksFor: next, checkRun: finished ? null : work.checkRun, lastRun: { keys, done: finished } };
    });
    return accepted;
  };
  store.update(agent, (work) => ({ ...work, checkRun: { seq, keys }, lastRun: { keys, done: false } }));
  mark(() => ({ status: "running" }), false);
  const onEvent = (event: TaskEvent<AgentStatusDto[]>) => {
    switch (event.event) {
      case "done": {
        const found = event.data.find((dto) => dto.id === agent);
        const at = found?.checked_at ?? "";
        const accepted = mark((key) => {
          const result = found?.capability_results?.[key];
          return result ? { status: "answered", result, checkedAt: at } : { status: "no-result", checkedAt: at };
        }, true, found);
        if (!accepted) break;
        if (found) observeAnswer(store, found);
        onDone();
        break;
      }
      case "failed":
        mark(() => ({ status: "error", error: event.data }), true);
        break;
      case "cancelled":
        mark(() => ({ status: "cancelled" }), true);
        break;
      case "progress":
        break;
    }
  };
  try {
    await transport.startAgentsProbe({ agents: [agent], focus: false, capability_checks: keys }, onEvent);
  } catch (error) {
    const dto = toErrorDto(error);
    mark(() => ({ status: "error", error: dto }), true);
  }
}

/**
 * The row's latest answer: this window's own check, unless the agent list carries a result from a later check.
 * A running or refused check is shown as it is; nothing is filled in for a row no check has looked at. Only evidence
 * about the latest installation observed for the agent is shown, whatever installation the list entry still names.
 */
export function rowAnswer(agent: AgentStatusDto, work: AgentWork, key: keyof Capabilities): RowCheck | null {
  const installation = installationKey(agent);
  // The installation the last settled answer naming this agent described; the entry itself before any answer.
  const latest = work.seen ?? installation;
  const listedOwn = work.checks[key];
  // An answer found on another installation says nothing about this one; a check still running is shown as it is.
  const own = listedOwn?.status === "running" || work.checksFor === null || work.checksFor === latest
    ? listedOwn
    : undefined;
  // An install or update replaced the installation and the list has not been read again: whether the entry still
  // names the replaced one or is the answer that found the new one, its results are being checked again.
  if (work.refreshingFrom !== null && (work.refreshingFrom === installation || work.unread)
    && own?.status !== "answered") {
    return { status: "running" };
  }
  // An entry behind what a check has since found speaks for an earlier installation: only this window's own answers
  // about the latest one are shown, and nothing claims a check is running when none is.
  if (installation !== latest) return own ?? null;
  const listed = agent.capability_results?.[key];
  const cached: RowCheck | null = listed ? { status: "answered", result: listed, checkedAt: agent.checked_at } : null;
  if (own?.status === "answered" && own.result.revision !== undefined && listed?.revision !== undefined) {
    return listed.revision > own.result.revision ? cached : own;
  }
  if (own?.status === "answered" || own?.status === "no-result") {
    // A later list answers for the row only when it holds a result for it; a later scan alone takes nothing away.
    return cached !== null && agent.checked_at > own.checkedAt ? cached : own;
  }
  if (own) return own;
  if (cached === null && work.automatic?.keys.includes(key)) return { status: "running" };
  return cached;
}

type Channel = "update" | "models";

async function ask(
  store: AgentWorkStore,
  transport: Transport,
  req: AgentMaintenanceReq,
  read: (work: AgentWork) => Pending<AgentMaintenanceResult> | undefined,
  write: (work: AgentWork, state: Pending<AgentMaintenanceResult>) => AgentWork,
): Promise<AgentMaintenanceResult | null> {
  const seq = store.nextSeq();
  const agent = req.agent;
  store.update(agent, (work) => write(work, { status: "running", seq }));
  // Only the newest request of this agent and channel may publish its answer.
  const current = () => {
    const state = read(store.get(agent));
    return state?.status === "running" && state.seq === seq;
  };
  try {
    const value = await transport.agentMaintenance(req);
    if (!current()) return null;
    store.update(agent, (work) => write(work, { status: "answered", value }));
    return value;
  } catch (error) {
    if (!current()) return null;
    store.update(agent, (work) => write(work, { status: "error", error: toErrorDto(error) }));
    return null;
  }
}

const channel = (name: Channel) => ({
  read: (work: AgentWork) => work[name],
  write: (work: AgentWork, state: Pending<AgentMaintenanceResult>) => ({ ...work, [name]: state }),
});

/** Asks whether a newer version is available through the supported installation method. Reads only. */
export function checkUpdate(store: AgentWorkStore, transport: Transport, agent: AgentStatusDto) {
  const { read, write } = channel("update");
  return ask(store, transport, { agent: agent.id, action: "check-update" }, read, (work, state) => ({
    ...write(work, state),
    updateFor: installationKey(agent),
  }));
}

export function installationKey(agent: AgentStatusDto): string {
  return JSON.stringify([agent.installed, agent.version, agent.source]);
}

/**
 * The rows a window checks by itself for an installed agent: every row whose check only reads this computer —
 * settings and link files, or the agent's own `--help` for its plug-in command, in the home folder and without
 * project commands. Detection and sign-in are answered by the agent scan itself. OpenCode's sign-in, default model
 * and plug-in command are read through its own service, which such a read may start, so they stay on request.
 */
export function automaticKeys(agent: AgentStatusDto): (keyof Capabilities)[] {
  if (!agent.installed) return [];
  const onRequest: ReadonlyArray<keyof Capabilities> = agent.id === "opencode"
    ? ["detect", "sign_in", "model_read", "pack_update"]
    : ["detect", "sign_in"];
  return CAPABILITY_KEYS.filter((key) => !onRequest.includes(key));
}

/**
 * Starts the automatic checks of every listed agent that needs them: an installation this window has not checked by
 * itself yet, whose list entry lacks a result for one of its automatic rows. A result the list already holds is kept,
 * so a rescan or another project changes nothing. After an install or update, once its own check has ended, every
 * automatic row of the new installation is checked again.
 */
export function runAutomaticChecks(
  store: AgentWorkStore,
  transport: Transport,
  agents: readonly AgentStatusDto[],
  onDone: () => void,
): void {
  for (const agent of agents) {
    const work = store.get(agent.id);
    const key = installationKey(agent);
    // An entry behind what a check has since found out about this agent starts nothing; the re-read list will.
    if (work.seen !== null && work.seen !== key) continue;
    if (work.automatic) continue;
    if (work.operation?.state.status === "running" || work.operation?.verification?.status === "running") continue;
    const keys = automaticKeys(agent);
    const afterChange = work.refreshingFrom !== null;
    if (!afterChange && (keys.length === 0 || work.automaticFor === key)) continue;
    const missing = afterChange ? keys : keys.filter((row) => !agent.capability_results?.[row]);
    store.update(agent.id, (now) => ({ ...now, automaticFor: key, refreshingFrom: null }));
    if (missing.length > 0) void runBackgroundChecks(store, transport, agent.id, missing, key, onDone);
  }
}

/**
 * The automatic check of `keys` for one agent: the same read-only request as a person's check, run beside it. Its
 * answers fill only rows no newer check of this window has answered or is answering; a refusal leaves the rows to the
 * Check buttons.
 */
async function runBackgroundChecks(
  store: AgentWorkStore,
  transport: Transport,
  agent: AgentId,
  keys: (keyof Capabilities)[],
  installation: string,
  onDone: () => void,
): Promise<void> {
  if (store.get(agent).automatic) return;
  const seq = store.nextSeq();
  // Replaced checks of this window that core may still run under this request's task key.
  const behind = store.get(agent).replaced;
  store.update(agent, (work) => ({ ...work, automatic: { seq, keys } }));
  const stop = () => store.update(agent, (work) => (work.automatic?.seq === seq ? { ...work, automatic: null } : work));
  // Once core has ended this request, a new installation it held back may be checked: it is let go, and the list is
  // read again so that its automatic check can start. Nothing else is retried.
  const ended = () => {
    if (!store.get(agent).replaced.includes(seq)) return;
    let release = false;
    store.update(agent, (work) => {
      const replaced = work.replaced.filter((other) => other !== seq);
      const blocked = work.blockedBy;
      if (!blocked || blocked.seqs.some((other) => replaced.includes(other))) return { ...work, replaced };
      release = true;
      return { ...work, replaced, blockedBy: null, automaticFor: work.automaticFor === blocked.for ? null : work.automaticFor };
    });
    if (release) onDone();
  };
  const onEvent = (event: TaskEvent<AgentStatusDto[]>) => {
    if (event.event === "progress") return;
    ended();
    if (event.event !== "done") {
      stop();
      return;
    }
    const found = event.data.find((dto) => dto.id === agent);
    let accepted = false;
    store.update(agent, (work) => {
      if (work.automatic?.seq !== seq) return work;
      accepted = true;
      if (!found) return { ...work, automatic: null };
      const next = installationKey(found);
      const kept = work.checksFor === null || work.checksFor === next
        ? work.checks
        : Object.fromEntries(Object.entries(work.checks).filter(([, check]) => check?.status === "running"));
      const checks = { ...kept };
      for (const key of keys) {
        // A check a person started, or answered later than this one began, speaks for its row.
        if (checks[key]) continue;
        const result = found.capability_results?.[key];
        checks[key] = result
          ? { status: "answered", result, checkedAt: found.checked_at }
          : { status: "no-result", checkedAt: found.checked_at };
      }
      return { ...work, checks, checksFor: next, automatic: null };
    });
    if (!accepted) return;
    if (found) observeAnswer(store, found);
    onDone();
  };
  try {
    await transport.startAgentsProbe({ agents: [agent], focus: false, capability_checks: keys }, onEvent);
  } catch (error) {
    stop();
    ended();
    // Only a refusal caused by a replaced check of this window waits for that check; any other refusal stays final.
    if (behind.length === 0 || toErrorDto(error).code !== "OAH_TASK_BUSY") return;
    let release = false;
    store.update(agent, (work) => {
      if (work.automaticFor !== installation || work.automatic !== null) return work;
      const seqs = behind.filter((other) => work.replaced.includes(other));
      if (seqs.length > 0) return { ...work, blockedBy: { for: installation, seqs } };
      // They ended before this refusal arrived.
      release = true;
      return { ...work, automaticFor: null };
    });
    if (release) onDone();
  }
}

/**
 * Runs the automatic checks of the agents on screen (all of them, or the one selected) whenever their list settles
 * with no agent scan of this window running. Agents nobody looks at start no program, and an entry that is a check's
 * answer waits for the list read that follows it.
 */
export function useAutomaticChecks(
  store: AgentWorkStore,
  transport: Transport,
  agents: { status: string; value?: readonly AgentStatusDto[]; answered?: readonly AgentId[] },
  selected: string | null,
  checking: boolean,
  onDone: () => void,
): void {
  const list = agents.status === "ready" ? agents.value ?? null : null;
  const answered = agents.status === "ready" ? agents.answered : undefined;
  useEffect(() => {
    if (!list || checking) return;
    const read = list.filter((agent) => !answered?.includes(agent.id));
    runAutomaticChecks(store, transport, selected === null ? read : read.filter((agent) => agent.id === selected), onDone);
  }, [store, transport, list, answered, selected, checking, onDone]);
}

export function currentUpdate(agent: AgentStatusDto, work: AgentWork): Pending<AgentMaintenanceResult> {
  return work.updateFor === installationKey(agent) ? work.update : EMPTY.update;
}

/** Lists the models the agent offers. Reads only; nothing is picked or saved. */
export function listModels(store: AgentWorkStore, transport: Transport, agent: AgentId) {
  const { read, write } = channel("models");
  return ask(store, transport, { agent, action: "list-models" }, read, (work, state) => {
    const next = write(work, state);
    if (state.status !== "answered") return next;
    // The picker starts at the current model when the list has it; otherwise nothing is picked.
    const ids = state.value.models?.map((model) => model.id) ?? [];
    const keep = ids.includes(work.selection) ? work.selection : "";
    const current = state.value.current_model && ids.includes(state.value.current_model) ? state.value.current_model : "";
    return { ...next, selection: keep || current, save: null };
  });
}

export function selectModel(store: AgentWorkStore, agent: AgentId, model: string) {
  store.update(agent, (work) => ({ ...work, selection: model }));
}

/** Saves the picked model, only on the person's own click. The shown current model changes only on core's `done`. */
export async function saveModel(store: AgentWorkStore, transport: Transport, agent: AgentId, model: string) {
  const value = await ask(
    store,
    transport,
    { agent, action: "use-model", model },
    (work) => (work.save?.model === model ? work.save.state : undefined),
    (work, state) => ({ ...work, save: { model, state } }),
  );
  if (value?.state === "done") {
    store.update(agent, (work) =>
      work.models.status === "answered"
        ? { ...work, models: { ...work.models, value: { ...work.models.value, current_model: value.current_model ?? model } } }
        : work,
    );
  }
}

async function verifyInstallation(
  store: AgentWorkStore, transport: Transport, id: AgentId, reload: () => void,
): Promise<void> {
  const publish = (verification: InstallVerification) =>
    store.update(id, (work) => work.operation
      ? { ...work, operation: { ...work.operation, verification } } : work);
  let settled = false;
  const finish = (verification: InstallVerification) => {
    if (settled) return;
    settled = true;
    publish(verification);
    reload();
  };
  publish({ status: "running" });
  const onEvent = (event: TaskEvent<AgentStatusDto[]>) => {
    if (event.event === "done") {
      const result = event.data.find((agent) => agent.id === id);
      if (result && !settled) observeAnswer(store, result);
      finish(result?.installed
        ? { status: "found", version: result.version }
        : { status: result?.status === "missing" ? "missing" : "failed" });
    } else if (event.event === "failed" || event.event === "cancelled") {
      finish({ status: "failed" });
    }
  };
  const req: AgentsProbeReq = { agents: [id], focus: false, sign_in: true, capability_checks: ["sign_in"] };
  const start = () => transport.startAgentsProbe(req, onEvent);
  try {
    await start();
  } catch (error) {
    if (!settled && toErrorDto(error).code === "OAH_TASK_BUSY") {
      await new Promise((resolve) => window.setTimeout(resolve, 350));
      try {
        await start();
        return;
      } catch {
        finish({ status: "failed" });
      }
    } else {
      finish({ status: "failed" });
    }
  }
}

export async function installOrUpdate(
  store: AgentWorkStore,
  transport: Transport,
  req: Extract<AgentMaintenanceReq, { action: "install" | "update" }>,
  reload: () => void,
) {
  const { agent: id, action } = req;
  const pending = store.get(id).operation;
  if (pending?.state.status === "running" || pending?.verification?.status === "running") return;
  const value = await ask(
    store,
    transport,
    req,
    (work) => (work.operation?.action === action ? work.operation.state : undefined),
    (work, state) => ({ ...work, operation: { action, state, verification: null } }),
  );
  if (value?.reason === "update-offer-stale" && req.action === "update") {
    store.update(id, (work) => ({
      ...work,
      operation: null,
      update: work.update.status === "answered" && work.update.value.update_offer?.id === req.update_offer
        ? { status: "answered", value } : work.update,
    }));
    return;
  }
  if (value?.state !== "done") return;
  // The installation this replaced: the one the update offer was checked on, or no installation at all.
  const before = action === "install" ? JSON.stringify([false, null, null]) : store.get(id).updateFor;
  store.update(id, (work) => ({
    ...forgetInstallation(work),
    // The list describes the replaced installation until the check below re-reads it; its results are old.
    refreshingFrom: before,
  }));
  void verifyInstallation(store, transport, id, reload);
  await listModels(store, transport, id);
}

/** The one action a selected card puts forward. */
export type NextAction = "install" | "update" | "use-model" | "check-all";

export function nextAction(agent: AgentStatusDto, work: AgentWork): NextAction {
  const op = work.operation;
  if (op?.state.status === "running" || op?.verification?.status === "running") return op.action;
  if (!agent.installed) return "install";
  const update = currentUpdate(agent, work);
  if (update.status === "answered" && (update.value.reason === "update-offer-stale"
    || (update.value.state === "available" && update.value.available_version && update.value.update_offer))) return "update";
  if (work.models.status === "answered" && work.models.value.model_configurable !== false
    && work.selection && work.selection !== work.models.value.current_model) return "use-model";
  return "check-all";
}
