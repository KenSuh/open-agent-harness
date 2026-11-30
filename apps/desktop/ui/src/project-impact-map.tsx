// 한국어: 영향 지도 실행 컨트롤 — 실행 상태를 프로젝트별로 따로 보관해 프로젝트를 바꿔도 결과가 섞이지 않게 하고, 지도 만들기·새로 고침과 선택형 Graphify 확인을 나눠 보여 준다.
import { useEffect, useId, useRef, useSyncExternalStore } from "react";
import type { ErrorDto, ImpactGraphState, ImpactMapAction, TaskId } from "./contract";
import { CoreText, rich, useT, type MessageId } from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";

const GRAPH_STATUS: Record<ImpactGraphState, MessageId> = {
  absent: "No Graphify file was found at the configured path.",
  available: "The Graphify file matches this checkout.",
  stale: "The Graphify file is from a different branch or commit.",
  unproven: "OAH could not verify which checkout produced the Graphify file.",
};

const REFUSALS: Partial<Record<string, MessageId>> = {
  OAH_IMPACT_NO_COMMIT: "Make the first commit to build an Impact Map.",
  OAH_PROJECT_TOOLS_GIT_LAYOUT: "Open a local Git working tree to build its Impact Map.",
  OAH_PROJECT_TOOLS_GIT_UNSUPPORTED: "The installed Git does not support this Impact Map operation.",
  OAH_PROJECT_TOOLS_GIT_UNTRUSTED: "OAH could not find a trusted Git executable.",
  OAH_PROJECT_TOOLS_UNSAFE_CONFIG: "Review the paths in the project's Impact Map settings.",
  OAH_PROJECT_TOOLS_UNSAFE_STORE: "OAH could not verify the local Impact Map storage folder.",
};

/** What went wrong: in the app's own words when it has them, otherwise as core said it. */
interface Problem {
  readonly error: ErrorDto;
  readonly message?: MessageId;
  readonly hint?: MessageId;
}

/**
 * What a finished Build or Refresh said about the map, and when. Nothing else is shown as the map's checked state,
 * and it is dropped as soon as a newer Build or Refresh starts: that run is then the newest thing about the map.
 */
export interface MapResult {
  readonly changed: boolean;
  readonly at: number;
}

/** One project's Impact Map run and its last answers. They stay with that project while another one is open. */
export interface MapRun {
  readonly projectName: string;
  /** Tells one run of this project from the next, so an old run's late event changes nothing. */
  readonly token: number;
  /** The action in progress, or `null`. */
  readonly action: ImpactMapAction | null;
  readonly taskId: TaskId | null;
  readonly cancelling: boolean;
  readonly message: MessageId | null;
  readonly problem: Problem | null;
  readonly graph: ImpactGraphState | null;
  readonly result: MapResult | null;
  /** Counts the runs that ended in a way that may have changed what the cards say. */
  readonly settles: number;
}

const IDLE: MapRun = {
  projectName: "",
  token: 0,
  action: null,
  taskId: null,
  cancelling: false,
  message: null,
  problem: null,
  graph: null,
  result: null,
  settles: 0,
};

/** Every project's run, by project ID. One per app window; an answer is written to the project that asked. */
export interface MapRuns {
  snapshot(): ReadonlyMap<string, MapRun>;
  subscribe(listener: () => void): () => void;
  patch(projectId: string, change: Partial<MapRun>): void;
  nextToken(): number;
}

export function createMapRuns(): MapRuns {
  let runs: ReadonlyMap<string, MapRun> = new Map();
  let token = 0;
  const listeners = new Set<() => void>();
  return {
    snapshot: () => runs,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    patch(projectId, change) {
      runs = new Map(runs).set(projectId, { ...(runs.get(projectId) ?? IDLE), ...change });
      listeners.forEach((listener) => listener());
    },
    nextToken: () => ++token,
  };
}

export function useMapRun(runs: MapRuns, projectId: string): MapRun {
  return useSyncExternalStore(runs.subscribe, runs.snapshot).get(projectId) ?? IDLE;
}

/**
 * Says which other projects still have an Impact Map run in progress. Their progress and results are shown only
 * under their own project.
 */
export function OtherProjectRuns({ runs, projectId }: { runs: MapRuns; projectId: string | null }) {
  const t = useT();
  const all = useSyncExternalStore(runs.subscribe, runs.snapshot);
  const names = Array.from(all)
    .filter(([id, run]) => id !== projectId && run.action !== null)
    .map(([, run]) => run.projectName);
  if (names.length === 0) return null;
  return (
    <p className="notice other-project-tasks" data-other-project-tasks>
      {rich(t("An Impact Map run is still in progress in another project: {names}. Its progress and result are shown when that project is the current one."), {
        names: <span translate="no">{names.join(", ")}</span>,
      })}
    </p>
  );
}

export function ImpactMapActions({
  transport,
  projectId,
  projectName,
  runs,
  hasMap,
  onSettled,
}: {
  transport: Transport;
  projectId: string;
  projectName: string;
  runs: MapRuns;
  hasMap: boolean;
  onSettled: () => void;
}) {
  const t = useT();
  const graphTitle = useId();
  const run = useMapRun(runs, projectId);
  const busy = run.action !== null;
  const canCancel = busy && run.taskId !== null && !run.cancelling;

  // A run that ends while this project is on screen is followed by one more read of the cards.
  const seen = useRef(run.settles);
  useEffect(() => {
    if (seen.current === run.settles) return;
    seen.current = run.settles;
    onSettled();
  }, [run.settles, onSettled]);

  async function start(action: ImpactMapAction) {
    const now = runs.snapshot().get(projectId) ?? IDLE;
    if (now.action) return;
    const token = runs.nextToken();
    const current = () => runs.snapshot().get(projectId) ?? IDLE;
    const mine = () => current().token === token;
    const end = (change: Partial<MapRun>, settled: boolean) => {
      runs.patch(projectId, {
        action: null,
        taskId: null,
        cancelling: false,
        ...change,
        settles: current().settles + (settled ? 1 : 0),
      });
    };
    runs.patch(projectId, {
      projectName,
      token,
      action,
      taskId: null,
      cancelling: false,
      problem: null,
      message: action === "refresh" ? "Preparing to build the map…" : "Checking the map and Graphify file…",
      // A Graphify check says nothing about the map, so it leaves what the last Build or Refresh found.
      ...(action === "refresh" ? { result: null } : null),
    });
    try {
      const id = await transport.startImpactMap({ project_id: projectId, input: { action } }, (event) => {
        if (!mine() || current().action === null) return;
        if (event.event === "progress") {
          if (current().cancelling) return;
          runs.patch(projectId, {
            message: event.data.done === 0
              ? "Checking the local Impact Map runner…"
              : action === "refresh" ? "Building the map locally…" : "Checking the Graphify file…",
          });
          return;
        }
        if (event.event === "failed") {
          end({ message: null, problem: { error: event.data } }, true);
          return;
        }
        if (event.event === "cancelled") {
          end({ message: "The run stopped. OAH is checking the current map.", problem: null }, true);
          return;
        }
        if (event.data.project_id !== projectId || event.data.action !== action) {
          end({
            message: null,
            problem: {
              error: { code: "UI_PROJECT_CHANGED", message: "The runner answered for a different project or action.", hint: "Try the action again from this project." },
              message: "The runner answered for a different project or action.",
              hint: "Try the action again from this project.",
            },
          }, false);
          return;
        }
        if (event.data.refusal) {
          const known = REFUSALS[event.data.refusal];
          end({
            graph: event.data.graph,
            message: null,
            problem: {
              error: { code: event.data.refusal, message: known ?? "OAH could not complete the Impact Map operation.", hint: null },
              message: known ?? "OAH could not complete the Impact Map operation.",
            },
          }, false);
          return;
        }
        end({
          graph: event.data.graph,
          problem: null,
          message: action === "status"
            ? "Checked the local map and graph."
            : event.data.changed ? "Impact Map built." : "The Impact Map was already current.",
          ...(action === "refresh" ? { result: { changed: event.data.changed, at: Date.now() } } : null),
        }, true);
      });
      if (mine() && current().action !== null) runs.patch(projectId, { taskId: id });
    } catch (err) {
      if (!mine() || current().action === null) return;
      end({ message: null, problem: { error: toErrorDto(err) } }, false);
    }
  }

  async function cancel() {
    const now = runs.snapshot().get(projectId) ?? IDLE;
    if (!now.action || !now.taskId || now.cancelling) return;
    const { token, taskId } = now;
    runs.patch(projectId, { cancelling: true, problem: null, message: "Stopping the Impact Map runner…" });
    try {
      await transport.taskCancel(taskId);
    } catch (err) {
      const after = runs.snapshot().get(projectId) ?? IDLE;
      if (after.token !== token || after.action === null) return;
      runs.patch(projectId, {
        cancelling: false,
        message: "The Impact Map job is still running.",
        problem: { error: toErrorDto(err) },
      });
    }
  }

  const problem = run.problem;
  return (
    <div className="impact-map-actions">
      <div className="tool-settings-actions">
        <button className="tool-save" type="button" aria-disabled={busy} onClick={() => void start("refresh")}>
          {hasMap ? t("Refresh Impact Map") : t("Build Impact Map")}
        </button>
        {busy ? (
          <button type="button" aria-disabled={!canCancel} onClick={() => void cancel()}>
            {t("Cancel")}
          </button>
        ) : null}
      </div>
      <div className="tool-settings-feedback" role="status">
        {run.message ? t(run.message) : ""}
      </div>
      {problem ? (
        <p className="status-error" role="alert">
          {problem.message ? t(problem.message) : <CoreText text={problem.error.message} />}{" "}
          {problem.hint ? (
            t(problem.hint)
          ) : problem.error.hint ? (
            <CoreText text={problem.error.hint} />
          ) : (
            <span translate="no">{problem.error.code}</span>
          )}
        </p>
      ) : null}
      <section className="tool-optional" aria-labelledby={graphTitle}>
        <h4 id={graphTitle}>{t("Graphify graph (optional)")}</h4>
        <p className="muted">
          {t("A Graphify graph is made with Graphify itself. The Impact Map is built and refreshed without one. This only checks whether an existing Graphify file matches this checkout.")}
        </p>
        <div className="tool-settings-actions">
          <button type="button" aria-disabled={busy} onClick={() => void start("status")}>
            {t("Check Graphify")}
          </button>
        </div>
        {run.graph ? (
          <p className="tool-optional-result" data-graph={run.graph}>
            {t(GRAPH_STATUS[run.graph])}
            {run.graph === "absent" ? " " + t("The Impact Map does not need one.") : ""}
          </p>
        ) : null}
      </section>
    </div>
  );
}
