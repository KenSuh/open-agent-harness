// 한국어: 에이전트 카드의 요청 결과 저장소 — 기능 확인·업데이트 확인·설치·모델 선택을 에이전트별로 따로 보관해 다른 에이전트 카드에 섞이지 않게 하고, 늦게 온 옛 답은 버린다.
import { useSyncExternalStore } from "react";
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
}

/** One store per window. Every entry is keyed by the agent a request named, so an answer only ever lands on its own card. */
export function createAgentWorkStore(): AgentWorkStore {
  const work = new Map<AgentId, AgentWork>();
  const listeners = new Set<() => void>();
  let seq = 0;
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
  };
}

export function useAgentWork(store: AgentWorkStore, id: AgentId): AgentWork {
  return useSyncExternalStore(store.subscribe, () => store.get(id));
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
  const mark = (row: (key: keyof Capabilities) => RowCheck, finished: boolean) =>
    store.update(agent, (work) => {
      if (work.checkRun?.seq !== seq) return work;
      const checks = { ...work.checks };
      for (const key of keys) checks[key] = row(key);
      return { ...work, checks, checkRun: finished ? null : work.checkRun, lastRun: { keys, done: finished } };
    });
  store.update(agent, (work) => ({ ...work, checkRun: { seq, keys }, lastRun: { keys, done: false } }));
  mark(() => ({ status: "running" }), false);
  const onEvent = (event: TaskEvent<AgentStatusDto[]>) => {
    switch (event.event) {
      case "done": {
        const found = event.data.find((dto) => dto.id === agent);
        const at = found?.checked_at ?? "";
        mark((key) => {
          const result = found?.capability_results?.[key];
          return result ? { status: "answered", result, checkedAt: at } : { status: "no-result", checkedAt: at };
        }, true);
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
 * A running or refused check is shown as it is; nothing is filled in for a row no check has looked at.
 */
export function rowAnswer(agent: AgentStatusDto, work: AgentWork, key: keyof Capabilities): RowCheck | null {
  const own = work.checks[key];
  const listed = agent.capability_results?.[key];
  const cached: RowCheck | null = listed ? { status: "answered", result: listed, checkedAt: agent.checked_at } : null;
  if (own?.status === "answered" && own.result.revision !== undefined && listed?.revision !== undefined) {
    return listed.revision > own.result.revision ? cached : own;
  }
  if (own?.status === "answered" || own?.status === "no-result") {
    if (agent.checked_at > own.checkedAt) {
      return cached;
    }
    return own;
  }
  if (own) return own;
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

function installationKey(agent: AgentStatusDto): string {
  return JSON.stringify([agent.installed, agent.version, agent.source]);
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
  store.update(id, (work) => ({
    ...work,
    checks: {},
    checkRun: null,
    lastRun: null,
    update: EMPTY.update,
    updateFor: null,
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
