// 한국어: 에이전트 목록 상태 훅 — 세션 캐시 읽기, 첫 확인·다시 확인 작업 추적, agents-changed 구독만 하고 판단은 코어에 맡긴다.
import { useCallback, useEffect, useRef, useState } from "react";
import type { AgentStatusDto, AgentsProbeReq, ErrorDto, Progress, TaskEvent, TaskStateName } from "./contract";
import type { MessageId, MessageParams } from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";

export type AgentsLoad =
  | { status: "loading" }
  /** `answered`: agents whose entry is an accepted check answer, not yet a list read. */
  | { status: "ready"; value: AgentStatusDto[]; answered?: readonly AgentStatusDto["id"][] }
  | { status: "error"; error: ErrorDto };

/** The agents probe this window started and follows through its task channel. */
export interface AgentCheck {
  id: string | null;
  origin: "initial" | "rescan";
  state: TaskStateName;
  progress: Progress | null;
}

/**
 * A window that loads is a window that became active: every agent is detected again and core checks sign-in
 * only where its own 60-second limit says it is due, exactly as the native focus probe does. Both send the same
 * request, so core runs one and refuses the other (OAH_TASK_BUSY) instead of running sign-in twice.
 */
export const INITIAL_PROBE: AgentsProbeReq = { sign_in: true, focus: true };
/** A manual rescan: all probes, sign-in included, regardless of when it was last checked. */
export const RESCAN_PROBE: AgentsProbeReq = { sign_in: true, focus: false };

const TASK_BUSY = "OAH_TASK_BUSY";
const STARTUP_TASK_POLL_MS = 1_000;
const STARTUP_TASK_POLL_ERROR_LIMIT = 3;

/** Stable callbacks that show a message; the controller's toasts. */
interface Notify {
  info: (id: MessageId, params?: MessageParams) => void;
  error: (error: ErrorDto) => void;
}

export function useAgents(transport: Transport, notify: Notify) {
  const [agents, setAgents] = useState<AgentsLoad>({ status: "loading" });
  const [check, setCheck] = useState<AgentCheck | null>(null);
  const [waitingSinceChange, setWaitingSinceChange] = useState<number | null>(null);
  const readSeq = useRef(0);
  const agentsChangeSeq = useRef(0);
  const listening = useRef(false);
  const checkRun = useRef(0);
  const checkRunning = useRef(false);
  const hasList = useRef(false);
  const { info, error: showError } = notify;

  /** Reads the session cache. Only the newest read may publish, so an older answer never replaces a newer one. */
  const reload = useCallback(() => {
    const seq = ++readSeq.current;
    transport.agentsList().then(
      (value) => {
        if (seq !== readSeq.current) return;
        hasList.current = true;
        setAgents({ status: "ready", value });
      },
      (error) => {
        if (seq !== readSeq.current) return;
        const dto = toErrorDto(error);
        if (hasList.current) showError(dto);
        else setAgents({ status: "error", error: dto });
      },
    );
  }, [transport, showError]);

  /**
   * Takes in a settled check answer that describes another installation of one agent than the list last read: the
   * agent's entry is that answer until a newer list read lands, and stays it when that read fails. A read started
   * before the answer can no longer publish; other agents keep their entries.
   */
  const accept = useCallback((agent: AgentStatusDto) => {
    ++readSeq.current;
    setAgents((load) => load.status === "ready" && load.value.some((entry) => entry.id === agent.id)
      ? {
        status: "ready",
        value: load.value.map((entry) => (entry.id === agent.id ? agent : entry)),
        answered: [...(load.answered ?? []).filter((id) => id !== agent.id), agent.id],
      }
      : load);
  }, []);

  const follow = useCallback(
    async (req: AgentsProbeReq, origin: AgentCheck["origin"]) => {
      const run = ++checkRun.current;
      const changesAtStart = agentsChangeSeq.current;
      const current = () => checkRun.current === run;
      let settled = false;
      if (origin === "initial") setWaitingSinceChange(null);
      checkRunning.current = true;
      setCheck({ id: null, origin, state: "running", progress: null });
      const finish = (state: TaskStateName): boolean => {
        if (settled || !current()) return false;
        settled = true;
        checkRunning.current = false;
        setCheck((task) => (task ? { ...task, state } : task));
        return true;
      };
      const onEvent = (event: TaskEvent<AgentStatusDto[]>) => {
        switch (event.event) {
          case "progress":
            if (!settled && current()) setCheck((task) => (task ? { ...task, progress: event.data } : task));
            break;
          case "done":
            if (finish("done")) {
              ++agentsChangeSeq.current;
              setWaitingSinceChange(null);
              reload();
              if (origin === "rescan") info("Agents checked: {count} agent(s).", { count: event.data.length });
            }
            break;
          case "failed":
            if (finish("failed")) showError(event.data);
            break;
          case "cancelled":
            if (finish("cancelled")) info("Agent check cancelled. Nothing changed.");
            break;
        }
      };
      try {
        const id = await transport.startAgentsProbe(req, onEvent);
        if (current()) setCheck((task) => (task ? { ...task, id } : task));
      } catch (error) {
        if (settled || !current()) return;
        settled = true;
        checkRunning.current = false;
        setCheck(null);
        const dto = toErrorDto(error);
        if (dto.code !== TASK_BUSY) {
          showError(dto);
        } else if (origin === "initial") {
          if (listening.current && agentsChangeSeq.current === changesAtStart) {
            setWaitingSinceChange(changesAtStart);
          }
        } else {
          info("An agent check like this one is already running; the list updates when it ends.");
        }
      }
    },
    [transport, reload, info, showError],
  );

  useEffect(() => {
    reload();
    let disposed = false;
    let unlisten: (() => void) | null = null;
    transport
      .onAgentsChanged(() => {
        if (disposed) return;
        // Invalidation signal only: answer by reading the cache again.
        ++agentsChangeSeq.current;
        setWaitingSinceChange(null);
        reload();
      })
      .then(
        (stop) => {
          if (disposed) {
            stop();
            return;
          }
          unlisten = stop;
          listening.current = true;
          void follow(INITIAL_PROBE, "initial");
        },
        (error) => {
          if (disposed) return;
          showError(toErrorDto(error));
          void follow(INITIAL_PROBE, "initial");
        },
      );
    return () => {
      disposed = true;
      listening.current = false;
      ++readSeq.current;
      ++checkRun.current;
      ++agentsChangeSeq.current;
      checkRunning.current = false;
      unlisten?.();
    };
  }, [transport, reload, follow, showError]);

  useEffect(() => {
    if (waitingSinceChange === null) return;
    let disposed = false;
    let timer: number | undefined;
    let consecutiveErrors = 0;
    const current = () => !disposed && agentsChangeSeq.current === waitingSinceChange;

    function scheduleCheck() {
      timer = window.setTimeout(() => {
        if (!current()) return;
        void transport.tasksList().then(
          (tasks) => {
            if (!current()) return;
            consecutiveErrors = 0;
            if (tasks.some((task) => task.kind === "agents-probe" && task.state === "running")) {
              scheduleCheck();
              return;
            }
            setWaitingSinceChange(null);
            reload();
          },
          (error) => {
            if (!current()) return;
            if (++consecutiveErrors < STARTUP_TASK_POLL_ERROR_LIMIT) {
              scheduleCheck();
              return;
            }
            setWaitingSinceChange(null);
            showError(toErrorDto(error));
          },
        );
      }, STARTUP_TASK_POLL_MS);
    }

    scheduleCheck();
    return () => {
      disposed = true;
      window.clearTimeout(timer);
    };
  }, [waitingSinceChange, transport, reload, showError]);

  const rescan = useCallback(async (req: AgentsProbeReq = RESCAN_PROBE) => {
    if (checkRunning.current) return; // one rescan from this window at a time
    await follow(req, "rescan");
  }, [follow]);

  const cancelCheck = useCallback(
    async (id: string) => {
      try {
        await transport.taskCancel(id);
      } catch (error) {
        showError(toErrorDto(error));
      }
    },
    [transport, showError],
  );

  const checking = check?.state === "running" || waitingSinceChange !== null;
  return {
    agents, check, checking, reload, rescan, cancelCheck, accept,
    checkOpenCodeDetails: () => rescan({ agents: ["opencode"], opencode_details: true }),
  };
}
