// 한국어: OAH v1.9.1 실시간 Supervisor 허브 — 내장 자동 시작 데몬 상태, MCP(oah mcp serve) 연결, 관리/외부 워커 목록, 프로젝트 리스·증거 게이트 요약, 점검 드로어, 종료 확인 대화상자, 실시간 워치독 알림 피드.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ActivityReader } from "./activity-reader";
import { AGENT_LABELS, isAgentId } from "./agentIdentity";
import type { ErrorDto } from "./contract";
import { CoreText, rich, useT, type MessageId } from "./i18n";
import { useActivityText } from "./i18n/activity";
import { ActivityRefreshing, attentionOf, summary, useActivitySnapshot } from "./project-activity";
import {
  isAlertSeverity,
  isWorkerActive,
  type EventSeverity,
  type SupervisorDaemonState,
  type SupervisorEvent,
  type SupervisorStatusDto,
  type WorkerDetail,
  type WorkerHealth,
  type WorkerState,
  type WorkerSummary,
} from "./supervisorContract";
import { toErrorDto, type SupervisorTransport } from "./transport/types";
import "./supervisor.css";

export type SupervisorTarget = "working" | "verification" | "next";

export interface SupervisorViewProps {
  readonly transport: SupervisorTransport;
  readonly projectId?: string | null;
  readonly activityReader?: ActivityReader;
  readonly onOpen?: (target: SupervisorTarget) => void;
}

const DAEMON_STATE_LABEL: Record<SupervisorDaemonState, MessageId> = {
  running: "Running",
  stopped: "Stopped",
  disabled: "Disabled",
};

const WORKER_STATE_LABEL: Record<WorkerState, MessageId> = {
  starting: "Starting",
  running: "Running",
  succeeded: "Succeeded",
  failed: "Failed",
  killed: "Killed",
  timed_out: "Timed out",
  detached_on_shutdown: "Detached",
};

const WORKER_HEALTH_LABEL: Record<WorkerHealth, MessageId> = {
  healthy: "Healthy",
  stall_warn: "Stall warning",
  stalled: "Stalled",
  alert: "Alert",
  finished: "Finished",
};

const SEVERITY_LABEL: Record<EventSeverity, MessageId> = {
  info: "Info",
  warn: "Warn",
  error: "Error",
  critical: "Critical",
};

function healthTone(worker: WorkerSummary): "good" | "warn" | "danger" | "muted" {
  if (worker.health === "stalled" || worker.health === "alert" || worker.state === "failed" || worker.state === "timed_out") {
    return "danger";
  }
  if (worker.health === "stall_warn") return "warn";
  if (worker.state === "running" || worker.state === "starting") return "good";
  return "muted";
}

function healthDisplay(worker: WorkerSummary): MessageId {
  if (worker.health === "stalled" || worker.health === "stall_warn" || worker.health === "alert") {
    return WORKER_HEALTH_LABEL[worker.health];
  }
  if (worker.state === "failed" || worker.state === "killed" || worker.state === "timed_out" || worker.state === "detached_on_shutdown") {
    return WORKER_STATE_LABEL[worker.state];
  }
  if (worker.state === "succeeded") return WORKER_STATE_LABEL.succeeded;
  return WORKER_HEALTH_LABEL[worker.health];
}

function engineDisplay(engine: string): string {
  return isAgentId(engine) ? AGENT_LABELS[engine] : engine;
}

function originDisplay(worker: WorkerSummary): string {
  if (worker.origin === "managed") return "OAH";
  const mux = worker.multiplexer.trim().toLowerCase();
  if (mux === "orca") return "Orca";
  if (mux === "tmux") return "tmux";
  if (mux === "vscode") return "VS Code";
  if (mux === "cursor") return "Cursor";
  if (mux === "terminal") return "Terminal";
  return worker.multiplexer || "external";
}

function formatDuration(seconds: number): string {
  if (seconds <= 0) return "0s";
  const hours = Math.floor(seconds / 3600);
  const mins = Math.floor((seconds % 3600) / 60);
  const secs = seconds % 60;
  if (hours > 0) return mins > 0 ? `${hours}h ${mins}m` : `${hours}h`;
  if (mins > 0) return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`;
  return `${secs}s`;
}

function mergeAlerts(existing: readonly SupervisorEvent[], incoming: readonly SupervisorEvent[]): SupervisorEvent[] {
  const bySeq = new Map<number, SupervisorEvent>();
  for (const item of existing) bySeq.set(item.seq, item);
  for (const item of incoming) bySeq.set(item.seq, item);
  return Array.from(bySeq.values()).sort((a, b) => b.seq - a.seq);
}

const EVENT_REFRESH_DEBOUNCE_MS = 150;

function SupervisorActivitySummary({
  activityReader,
  refreshTick,
  onOpen,
  onActiveLeasesChange,
}: {
  readonly activityReader: ActivityReader;
  readonly refreshTick: number;
  readonly onOpen?: (target: SupervisorTarget) => void;
  readonly onActiveLeasesChange?: () => void;
}) {
  const t = useT();
  const at = useActivityText();
  const [activity, again] = useActivitySnapshot(activityReader);
  const lastTick = useRef(refreshTick);
  useEffect(() => {
    if (refreshTick !== lastTick.current) {
      lastTick.current = refreshTick;
      again();
    }
  }, [refreshTick, again]);

  const snapshot = activity.phase === "ready" && activity.value.state === "ready" ? activity.value : null;
  const active = snapshot?.sessions.filter((session) => session.state === "active").length ?? 0;
  const expired = snapshot?.sessions.filter((session) => session.state === "expired").length ?? 0;
  const prevActiveRef = useRef<number | null>(null);
  useEffect(() => {
    if (!snapshot) return;
    if (prevActiveRef.current !== null && prevActiveRef.current !== active) {
      onActiveLeasesChange?.();
    }
    prevActiveRef.current = active;
  }, [snapshot, active, onActiveLeasesChange]);
  const counts = snapshot ? summary(snapshot.gates) : null;
  const attention = counts ? attentionOf(counts) : 0;

  const leaseText =
    activity.phase === "loading"
      ? t("Reading this project's leases…")
      : snapshot
        ? t("{active} active, {expired} expired.", { active, expired })
        : t("No lease records can be read for this project.");

  const gateText =
    activity.phase === "loading"
      ? t("Reading this project's evidence gates…")
      : !counts
        ? t("No gate ledger can be read for this project.")
        : snapshot!.gates.length === 0
          ? t("No evidence gate is recorded in this project yet.")
          : [
              t("{passed} passed, {failed} failed, {running} running, {pending} not run, {landing} at landing.", counts),
              attention > 0 ? at("{count} need attention.", { count: attention }) : "",
              counts.abandoned > 0 ? at("{count} abandoned, not counted as passed.", { count: counts.abandoned }) : "",
            ]
              .filter(Boolean)
              .join(" ");

  return (
    <section className="sup-section" aria-labelledby="sup-activity-title" data-supervisor-activity="">
      <div className="sup-section-head">
        <h2 id="sup-activity-title">{t("Leases & evidence gates")}</h2>
      </div>
      <ActivityRefreshing read={activity} />
      <div className="sup-activity-grid">
        <article className="sup-activity-card" data-supervisor-leases="">
          <div className="sup-activity-card-body">
            <h3>{t("Leases")}</h3>
            <p>{leaseText}</p>
          </div>
          {onOpen ? (
            <button type="button" data-supervisor-open-working="" onClick={() => onOpen("working")}>
              {t("Open Working")}
            </button>
          ) : null}
        </article>
        <article className="sup-activity-card" data-supervisor-gates="">
          <div className="sup-activity-card-body">
            <h3>{t("Evidence gates")}</h3>
            <p>{gateText}</p>
          </div>
          {onOpen ? (
            <button type="button" data-supervisor-open-verification="" onClick={() => onOpen("verification")}>
              {t("Open Verification")}
            </button>
          ) : null}
        </article>
      </div>
    </section>
  );
}

export function SupervisorView({ transport, projectId = null, activityReader, onOpen }: SupervisorViewProps) {
  const t = useT();
  const [status, setStatus] = useState<SupervisorStatusDto | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<ErrorDto | null>(null);
  const [busyAction, setBusyAction] = useState<"start" | "stop" | "refresh" | null>(null);
  const [refreshTick, setRefreshTick] = useState(0);
  const [alerts, setAlerts] = useState<SupervisorEvent[]>([]);
  const [ackingSeqs, setAckingSeqs] = useState<ReadonlySet<number>>(() => new Set());
  const [inspectedId, setInspectedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<WorkerDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<ErrorDto | null>(null);
  const [killTarget, setKillTarget] = useState<WorkerSummary | null>(null);
  const [killing, setKilling] = useState(false);
  const killDialogRef = useRef<HTMLDialogElement | null>(null);
  const mountedRef = useRef(true);
  const statusRequestSeqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadStatus = useCallback(async () => {
    const requestSeq = ++statusRequestSeqRef.current;
    try {
      const next = await transport.supervisorStatus({ project_id: projectId ?? undefined });
      if (!mountedRef.current || requestSeq !== statusRequestSeqRef.current) return;
      setStatus(next);
      setAlerts((prev) => mergeAlerts(prev, next.recent_alerts));
      setError(null);
    } catch (err) {
      if (!mountedRef.current || requestSeq !== statusRequestSeqRef.current) return;
      setError(toErrorDto(err));
    } finally {
      if (mountedRef.current && requestSeq === statusRequestSeqRef.current) {
        setLoading(false);
      }
    }
  }, [transport, projectId]);

  const effectiveProjectIdRef = useRef<string | null>(projectId);

  useEffect(() => {
    effectiveProjectIdRef.current = projectId;
    setStatus(null);
    setAlerts([]);
    setInspectedId(null);
    setDetail(null);
    setDetailError(null);
    setKillTarget(null);
    setLoading(true);
    void loadStatus();
  }, [loadStatus, projectId]);

  useEffect(() => {
    effectiveProjectIdRef.current = status?.project_id ?? projectId;
  }, [status?.project_id, projectId]);

  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];
    let refreshTimer: ReturnType<typeof setTimeout> | null = null;

    const scheduleStatusRefresh = () => {
      if (!active) return;
      if (refreshTimer !== null) {
        clearTimeout(refreshTimer);
      }
      refreshTimer = setTimeout(() => {
        refreshTimer = null;
        if (active) void loadStatus();
      }, EVENT_REFRESH_DEBOUNCE_MS);
    };

    void transport
      .onSupervisorEvent((event) => {
        if (!active) return;
        const isDaemonLifecycle =
          event.kind === "daemon_started" || event.kind === "daemon_draining";
        const targetProjectId = effectiveProjectIdRef.current;
        const matchesProject = !targetProjectId || event.project_id === targetProjectId;
        if (!matchesProject && !isDaemonLifecycle) {
          return;
        }
        if (matchesProject && isAlertSeverity(event.severity)) {
          setAlerts((prev) => mergeAlerts(prev, [event]));
        }
        // Reflect stall/error events in the worker table immediately and refresh snapshot.
        if (matchesProject && event.worker_id) {
          setStatus((prev) => {
            if (!prev) return prev;
            const workers = prev.workers.map((w) => {
              if (w.worker_id !== event.worker_id) return w;
              let health = w.health;
              if (event.kind === "worker_stalled") health = "stalled";
              else if (event.kind === "worker_stalled_warn") health = "stall_warn";
              else if (event.severity === "error" || event.severity === "critical") health = "alert";
              return {
                ...w,
                health,
                alerts_count: isAlertSeverity(event.severity) ? w.alerts_count + 1 : w.alerts_count,
              };
            });
            return { ...prev, workers };
          });
        }
        scheduleStatusRefresh();
      })
      .then((unlisten) => {
        if (active) unlisteners.push(unlisten);
        else unlisten();
      });

    void transport
      .onSupervisorChanged(() => {
        scheduleStatusRefresh();
      })
      .then((unlisten) => {
        if (active) unlisteners.push(unlisten);
        else unlisten();
      });

    return () => {
      active = false;
      if (refreshTimer !== null) {
        clearTimeout(refreshTimer);
        refreshTimer = null;
      }
      for (const unlisten of unlisteners) unlisten();
    };
  }, [transport, projectId, loadStatus]);

  useEffect(() => {
    const dialog = killDialogRef.current;
    if (!dialog) return;
    if (killTarget) {
      if (!dialog.open) {
        if (typeof dialog.showModal === "function") {
          dialog.showModal();
        } else {
          dialog.setAttribute("open", "");
        }
      }
    } else if (dialog.open) {
      if (typeof dialog.close === "function") {
        dialog.close();
      } else {
        dialog.removeAttribute("open");
      }
    }
  }, [killTarget]);

  const handleStart = async () => {
    setBusyAction("start");
    setError(null);
    try {
      const next = await transport.supervisorStart();
      if (!mountedRef.current) return;
      setStatus(next);
      setAlerts((prev) => mergeAlerts(prev, next.recent_alerts));
    } catch (err) {
      if (mountedRef.current) setError(toErrorDto(err));
    } finally {
      if (mountedRef.current) setBusyAction(null);
    }
  };

  const handleStop = async () => {
    setBusyAction("stop");
    setError(null);
    try {
      await transport.supervisorStop({ force: false, if_idle: false });
      if (!mountedRef.current) return;
      await loadStatus();
    } catch (err) {
      if (mountedRef.current) setError(toErrorDto(err));
    } finally {
      if (mountedRef.current) setBusyAction(null);
    }
  };

  const handleRefresh = async () => {
    setBusyAction("refresh");
    setRefreshTick((n) => n + 1);
    try {
      await loadStatus();
    } finally {
      if (mountedRef.current) setBusyAction(null);
    }
  };

  const handleInspect = async (workerId: string) => {
    setInspectedId(workerId);
    setDetail(null);
    setDetailError(null);
    setDetailLoading(true);
    try {
      const inspected = await transport.supervisorInspectWorker({ worker_id: workerId, tail_lines: 200 });
      if (!mountedRef.current) return;
      setDetail(inspected);
    } catch (err) {
      if (mountedRef.current) setDetailError(toErrorDto(err));
    } finally {
      if (mountedRef.current) setDetailLoading(false);
    }
  };

  const handleConfirmKill = async () => {
    if (!killTarget) return;
    setKilling(true);
    setError(null);
    try {
      await transport.supervisorKillWorker({
        worker_id: killTarget.worker_id,
        force: true,
        reason: "Stopped from OAH Desktop Supervisor UI",
        project_id: killTarget.project_id ?? status?.project_id ?? projectId,
      });
      if (!mountedRef.current) return;
      const killedId = killTarget.worker_id;
      setKillTarget(null);
      setRefreshTick((n) => n + 1);
      await loadStatus();
      if (inspectedId === killedId) {
        void handleInspect(killedId);
      }
    } catch (err) {
      if (mountedRef.current) {
        setError(toErrorDto(err));
        setKillTarget(null);
      }
    } finally {
      if (mountedRef.current) setKilling(false);
    }
  };

  const handleAckAlert = async (seq: number) => {
    setAckingSeqs((prev) => new Set(prev).add(seq));
    setError(null);
    try {
      const res = await transport.supervisorAckAlert({ seq });
      if (!mountedRef.current) return;
      if (res.acked) {
        setAlerts((prev) => prev.map((a) => (a.seq === seq ? { ...a, acked: true } : a)));
      }
    } catch (err) {
      if (mountedRef.current) setError(toErrorDto(err));
    } finally {
      if (mountedRef.current) {
        setAckingSeqs((prev) => {
          const next = new Set(prev);
          next.delete(seq);
          return next;
        });
      }
    }
  };

  const workers = status?.workers ?? [];
  const unackedCount = useMemo(() => alerts.filter((a) => !a.acked).length, [alerts]);
  const daemonState: SupervisorDaemonState = status?.state ?? "stopped";
  const autoStart = status?.auto_start ?? null;
  const mcpParts = {
    command: <code translate="no">oah mcp serve</code>,
    setting: <code translate="no">[supervisor] auto_start = true</code>,
    file: <code translate="no">settings.toml</code>,
  };
  const ledeMessage: MessageId =
    daemonState === "disabled"
      ? "Live orchestration hub. Supervisor is disabled in this environment, so {command} will not start the daemon."
      : autoStart === false
        ? "Live orchestration hub. Auto-start is off, so the Supervisor daemon runs only when started manually to coordinate active workers, leases, and evidence gates over {command}."
        : autoStart === true
          ? "Live auto-orchestration hub. The built-in auto-start daemon coordinates active workers, leases, and evidence gates over {command}."
          : "Live orchestration hub. Coordinates active workers, leases, and evidence gates over {command}.";
  const mcpMessage: MessageId =
    daemonState === "running"
      ? "Agents connect through {command}; the built-in Supervisor daemon is running and ready to coordinate workers."
      : daemonState === "disabled"
        ? "Supervisor is disabled in this environment; {command} will not auto-start the daemon."
        : status === null
          ? loading
            ? "Checking Supervisor status for {command}…"
            : "Could not read Supervisor status for {command}. Refresh to try again."
          : autoStart === false
            ? "Auto-start is off, so {command} will not launch the daemon automatically. Start it here, or set {setting} in {file} to re-enable auto-start."
            : "Built-in auto-start launches the Supervisor daemon automatically when an agent connects via {command}, or you can start it here.";

  return (
    <div className="sup" data-supervisor-state={daemonState}>
      <p className="sup-lede" data-supervisor-lede="">
        {rich(t(ledeMessage), mcpParts)}
      </p>

      <section className="sup-head" aria-label={t("Supervisor daemon status")}>
        <div className="sup-head-main">
          <span className="sup-pill" data-supervisor-pill={daemonState} data-state={daemonState}>
            {t(DAEMON_STATE_LABEL[daemonState])}
          </span>
          {status ? (
            <span className="sup-badge" data-tone={status.auto_start ? "good" : "muted"} data-supervisor-autostart={status.auto_start ? "on" : "off"}>
              {status.auto_start ? t("Auto-start on") : t("Auto-start off")}
            </span>
          ) : null}
          {status?.daemon ? (
            <p className="sup-meta">
              <span>
                {t("PID")} <code translate="no">{status.daemon.pid}</code>
              </span>
              <span>
                {t("Version")} <code translate="no">{status.daemon.oah_version}</code>
              </span>
              <span>
                {t("Uptime")} <span translate="no">{formatDuration(status.daemon.uptime_secs)}</span>
              </span>
              <span>
                {t("Idle timeout")} <span translate="no">{formatDuration(status.idle_shutdown_secs)}</span>
              </span>
            </p>
          ) : status ? (
            <p className="sup-meta">
              <span>
                {t("Idle timeout")} <span translate="no">{formatDuration(status.idle_shutdown_secs)}</span>
              </span>
            </p>
          ) : (
            <p className="sup-meta">{loading ? t("Loading Supervisor status…") : null}</p>
          )}
        </div>
        <div className="sup-head-actions">
          {daemonState === "running" ? (
            <button
              type="button"
              className="sup-btn-danger"
              data-supervisor-stop=""
              disabled={busyAction !== null}
              onClick={() => void handleStop()}
            >
              {busyAction === "stop" ? t("Stopping…") : t("Stop")}
            </button>
          ) : (
            <button
              type="button"
              className="sup-btn-primary"
              data-supervisor-start=""
              disabled={busyAction !== null || daemonState === "disabled"}
              onClick={() => void handleStart()}
            >
              {busyAction === "start" ? t("Starting…") : t("Start")}
            </button>
          )}
          <button
            type="button"
            data-supervisor-refresh=""
            disabled={busyAction !== null}
            onClick={() => void handleRefresh()}
          >
            {busyAction === "refresh" ? t("Refreshing…") : t("Refresh")}
          </button>
        </div>
      </section>

      <section className="sup-connect" aria-label={t("MCP connection")} data-supervisor-mcp="">
        <div className="sup-connect-head">
          <strong>{t("MCP connection")}</strong>
          <code translate="no">oah mcp serve</code>
        </div>
        <p className="muted">{rich(t(mcpMessage), mcpParts)}</p>
      </section>

      {status?.state === "disabled" ? (
        <div className="sup-banner" role="status" data-supervisor-disabled="">
          <strong translate="no">{status.disabled_code ?? "OAH_SUP_DISABLED"}</strong>
          <p>{t("Supervisor is disabled for this environment.")}</p>
          {status.disabled_reason ? (
            <p className="muted">
              <CoreText text={status.disabled_reason} />
            </p>
          ) : null}
        </div>
      ) : null}

      {error ? (
        <div className="sup-banner" data-tone="error" role="alert" data-supervisor-error="">
          <strong translate="no">{error.code}</strong>
          <p>
            <CoreText text={error.message} />
          </p>
          {error.hint ? (
            <p className="muted">
              <CoreText text={error.hint} />
            </p>
          ) : null}
        </div>
      ) : null}

      <section className="sup-section" aria-labelledby="sup-workers-title">
        <div className="sup-section-head">
          <h2 id="sup-workers-title">{t("Workers")}</h2>
          <span className="sup-count" data-supervisor-worker-count="">
            {t("{count} workers", { count: workers.length })}
          </span>
        </div>

        {workers.length === 0 ? (
          <p className="sup-empty" data-supervisor-workers-empty="">
            {t("No active or recent workers yet.")}
          </p>
        ) : (
          <div className="sup-table-wrap" tabIndex={0} role="region" aria-labelledby="sup-workers-title">
            <table className="sup-table">
              <caption>{t("Active and recent workers")}</caption>
              <thead>
                <tr>
                  <th scope="col">{t("Worker / Task")}</th>
                  <th scope="col">{t("Engine")}</th>
                  <th scope="col">{t("Origin")}</th>
                  <th scope="col">{t("Health")}</th>
                  <th scope="col">{t("Effort")}</th>
                  <th scope="col">{t("Actions")}</th>
                </tr>
              </thead>
              <tbody>
                {workers.map((worker) => {
                  const active = isWorkerActive(worker.state);
                  const tone = healthTone(worker);
                  const healthLabel = t(healthDisplay(worker));
                  return (
                    <tr key={worker.worker_id} data-worker-id={worker.worker_id}>
                      <th scope="row">
                        <div className="sup-worker-cell">
                          <span className="sup-worker-task" translate="no">
                            {worker.task}
                          </span>
                          <code className="sup-worker-id" translate="no">
                            {worker.worker_id}
                          </code>
                        </div>
                      </th>
                      <td data-label={t("Engine")}>
                        <span translate="no">{engineDisplay(worker.engine)}</span>
                      </td>
                      <td data-label={t("Origin")}>
                        <span translate="no">{originDisplay(worker)}</span>
                      </td>
                      <td data-label={t("Health")}>
                        <span
                          className="sup-badge"
                          data-tone={tone}
                          data-worker-health={worker.health}
                          data-worker-state={worker.state}
                        >
                          {healthLabel}
                        </span>
                      </td>
                      <td data-label={t("Effort")}>
                        <span translate="no">{worker.effort}</span>
                        {worker.effort_clamped_from ? (
                          <span className="sup-badge" data-tone="warn" title={t("Capped from {from}", { from: worker.effort_clamped_from })}>
                            {t("Capped")}
                          </span>
                        ) : null}
                      </td>
                      <td data-label={t("Actions")}>
                        <div className="sup-row-actions">
                          <button
                            type="button"
                            data-inspect-worker={worker.worker_id}
                            onClick={() => void handleInspect(worker.worker_id)}
                          >
                            {t("Inspect")}
                          </button>
                          {active ? (
                            <button
                              type="button"
                              className="sup-btn-danger"
                              data-kill-worker={worker.worker_id}
                              onClick={() => setKillTarget(worker)}
                            >
                              {t("Kill")}
                            </button>
                          ) : null}
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </section>

      {inspectedId ? (
        <aside className="sup-drawer" aria-labelledby="sup-drawer-title" data-supervisor-drawer={inspectedId}>
          <div className="sup-drawer-head">
            <h3 id="sup-drawer-title">
              {t("Worker inspector")} <code translate="no">{inspectedId}</code>
            </h3>
            <button
              type="button"
              data-supervisor-drawer-close=""
              onClick={() => {
                setInspectedId(null);
                setDetail(null);
                setDetailError(null);
              }}
            >
              {t("Close")}
            </button>
          </div>
          {detailLoading ? <p className="muted">{t("Loading worker details…")}</p> : null}
          {detailError ? (
            <div className="sup-banner" data-tone="error" role="alert">
              <strong translate="no">{detailError.code}</strong>
              <p>
                <CoreText text={detailError.message} />
              </p>
            </div>
          ) : null}
          {detail ? (
            <>
              <dl className="sup-facts">
                <dt>{t("Task")}</dt>
                <dd translate="no">{detail.summary.task}</dd>
                <dt>{t("Engine")}</dt>
                <dd translate="no">{engineDisplay(detail.summary.engine)}</dd>
                <dt>{t("Origin")}</dt>
                <dd translate="no">{originDisplay(detail.summary)}</dd>
                <dt>{t("PID")}</dt>
                <dd translate="no">{detail.summary.pid && detail.summary.pid > 0 ? detail.summary.pid : "—"}</dd>
                <dt>{t("Working folder")}</dt>
                <dd>
                  <code translate="no">{detail.cwd}</code>
                </dd>
                {detail.worktree ? (
                  <>
                    <dt>{t("Worktree")}</dt>
                    <dd>
                      <code translate="no">{detail.worktree}</code>
                    </dd>
                  </>
                ) : null}
                {detail.scope.length > 0 ? (
                  <>
                    <dt>{t("Scope")}</dt>
                    <dd>
                      <code translate="no">{detail.scope.join(", ")}</code>
                    </dd>
                  </>
                ) : null}
                {detail.summary.bundle_digest ? (
                  <>
                    <dt>{t("Bundle digest")}</dt>
                    <dd>
                      <code translate="no">{detail.summary.bundle_digest}</code>
                    </dd>
                  </>
                ) : null}
              </dl>
              <div>
                <h4>{t("Output tail")}</h4>
                {detail.summary.tail.length === 0 ? (
                  <p className="muted">{t("No output lines recorded yet.")}</p>
                ) : (
                  <pre className="sup-tail" translate="no">
                    {detail.summary.tail.map((line, index) => (
                      <div key={`${line.ts}-${index}`} className={line.stream === "stderr" ? "sup-tail-stderr" : undefined}>
                        {line.text}
                      </div>
                    ))}
                  </pre>
                )}
              </div>
            </>
          ) : null}
        </aside>
      ) : null}

      {projectId && activityReader ? (
        <SupervisorActivitySummary
          activityReader={activityReader}
          refreshTick={refreshTick}
          onOpen={onOpen}
          onActiveLeasesChange={() => void loadStatus()}
        />
      ) : null}

      <section className="sup-section" aria-labelledby="sup-alerts-title">
        <div className="sup-section-head">
          <h2 id="sup-alerts-title">{t("Watchdog alerts")}</h2>
          <span className="sup-count" data-supervisor-alert-count="">
            {t("{count} unacknowledged", { count: unackedCount })}
          </span>
        </div>

        {alerts.length === 0 ? (
          <p className="sup-empty" data-supervisor-alerts-empty="">
            {t("No watchdog alerts.")}
          </p>
        ) : (() => {
          const unackedAlerts = alerts.filter((alert) => !alert.acked);
          const ackedAlerts = alerts.filter((alert) => alert.acked);
          const renderAlertCard = (alert: SupervisorEvent) => {
            const acking = ackingSeqs.has(alert.seq);
            return (
              <li
                key={alert.seq}
                className="sup-alert"
                data-alert-seq={alert.seq}
                data-severity={alert.severity}
                data-acked={alert.acked ? "true" : "false"}
              >
                <div className="sup-alert-head">
                  <div className="sup-alert-meta">
                    <span
                      className="sup-badge"
                      data-tone={
                        alert.severity === "error" || alert.severity === "critical"
                          ? "danger"
                          : alert.severity === "warn"
                            ? "warn"
                            : "muted"
                      }
                    >
                      {t(SEVERITY_LABEL[alert.severity])}
                    </span>
                    {alert.code ? <code translate="no">{alert.code}</code> : null}
                    <time dateTime={alert.ts} translate="no">
                      {alert.ts}
                    </time>
                    {alert.task ? (
                      <span translate="no">{alert.task}</span>
                    ) : null}
                    {alert.worker_id ? (
                      <code translate="no">{alert.worker_id}</code>
                    ) : null}
                  </div>
                  <div className="sup-alert-controls">
                    {alert.worker_id ? (
                      <button
                        type="button"
                        onClick={() => void handleInspect(alert.worker_id!)}
                      >
                        {t("Inspect")}
                      </button>
                    ) : null}
                    {alert.acked ? (
                      <span className="sup-badge" data-tone="muted" data-alert-acked={alert.seq}>
                        {t("Acknowledged")}
                      </span>
                    ) : (
                      <button
                        type="button"
                        data-ack-alert={alert.seq}
                        disabled={acking}
                        onClick={() => void handleAckAlert(alert.seq)}
                      >
                        {acking ? t("Acknowledging…") : t("Acknowledge")}
                      </button>
                    )}
                  </div>
                </div>
                <p className="sup-alert-summary">
                  <CoreText text={alert.summary} />
                </p>
                {alert.recommended_action ? (
                  <p className="sup-alert-action">
                    <CoreText text={alert.recommended_action} />
                  </p>
                ) : null}
              </li>
            );
          };
          return (
            <>
              {unackedAlerts.length === 0 ? (
                <p className="sup-empty" data-supervisor-unacked-empty="">
                  {t("No unacknowledged watchdog alerts.")}
                </p>
              ) : (
                <ul className="sup-alerts" data-supervisor-alert-list="">
                  {unackedAlerts.map(renderAlertCard)}
                </ul>
              )}
              {ackedAlerts.length > 0 ? (
                <details className="sup-acked-alerts" data-supervisor-acked-alerts="">
                  <summary className="sup-acked-summary">
                    {t("Acknowledged alerts ({count})", { count: ackedAlerts.length })}
                  </summary>
                  <ul className="sup-alerts" data-supervisor-acked-list="">
                    {ackedAlerts.map(renderAlertCard)}
                  </ul>
                </details>
              ) : null}
            </>
          );
        })()}
      </section>

      <dialog
        ref={killDialogRef}
        className="sup-dialog"
        aria-labelledby="sup-kill-dialog-title"
        data-supervisor-kill-dialog=""
        onCancel={(event) => {
          event.preventDefault();
          if (!killing) setKillTarget(null);
        }}
      >
        <h1 id="sup-kill-dialog-title">{t("Kill worker?")}</h1>
        {killTarget ? (
          <p>
            {t("Stop worker {worker} on task {task} immediately? Unsaved work inside the worker process will be terminated.", {
              worker: killTarget.worker_id,
              task: killTarget.task,
            })}
          </p>
        ) : null}
        <div className="sup-dialog-actions">
          <button
            type="button"
            autoFocus
            data-kill-cancel=""
            disabled={killing}
            onClick={() => setKillTarget(null)}
          >
            {t("Cancel")}
          </button>
          <button
            type="button"
            className="sup-btn-danger"
            data-kill-confirm=""
            disabled={killing}
            onClick={() => void handleConfirmKill()}
          >
            {killing ? t("Killing…") : t("Kill worker")}
          </button>
        </div>
      </dialog>
    </div>
  );
}
