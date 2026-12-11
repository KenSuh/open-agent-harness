// 한국어: 영향 지도 실행 컨트롤 — 실행 상태를 프로젝트별로 따로 보관해 프로젝트를 바꿔도 결과가 섞이지 않게 하고, 지도 만들기·새로 고침과 선택형 Graphify 확인을 나눠 보여 준다.
import { useEffect, useId, useRef, useSyncExternalStore } from "react";
import type { ErrorDto, ImpactGraphState, ImpactGraphSummaryDto, ImpactMapAction, ImpactMapFactsDto, ImpactMapRunDto, TaskId } from "./contract";
import { CoreText, rich, useI18n, useT, type Locale, type MessageId, type Translate } from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";

const GRAPH_STATUS: Record<ImpactGraphState, MessageId> = {
  absent: "No Graphify file was found at the configured path.",
  available: "The Graphify file matches this checkout.",
  stale: "The Graphify file is from a different branch or commit.",
  unproven: "OAH could not verify which checkout produced the Graphify file.",
};

export const REFUSALS: Partial<Record<string, MessageId>> = {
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
  /** Counts of the verified Graphify file, kept only while `graph` is `available`. */
  readonly graphSummary: ImpactGraphSummaryDto | null;
  /**
   * What the newest answer said about the stored map file: its actual build time and file count. `null` when that
   * answer carried none (an older core, or no verified map); the time of a check never stands in for it.
   */
  readonly map: ImpactMapFactsDto | null;
  readonly result: MapResult | null;
  /**
   * Whether a finished answer about the map (done or refused) has arrived. `map` is then that newest answer's facts,
   * and only those say the map is current; `result` stays as the last Build or Refresh's history.
   */
  readonly observed: boolean;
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
  graphSummary: null,
  map: null,
  result: null,
  observed: false,
  settles: 0,
};

/**
 * The graph state, its verified counts and the map facts an answer carries. An answer without facts (an older core,
 * or no verified map) clears them, so an earlier answer's build time is never shown as this one's.
 */
function factsOf(data: ImpactMapRunDto): Partial<MapRun> {
  return {
    graph: data.graph,
    graphSummary: data.graph === "available" && data.graph_summary ? data.graph_summary : null,
    map: data.map ?? null,
    observed: true,
  };
}

/**
 * "Last built …" for the stored map, in the reader's date and time, with its file count when core gave one (zero
 * included). `null` without a stored build time: the time of a check is never shown in its place.
 */
export function mapBuiltText(map: ImpactMapFactsDto | null, locale: Locale, t: Translate): string | null {
  if (!map?.updated_at) return null;
  const at = new Date(map.updated_at);
  if (Number.isNaN(at.getTime())) return null;
  const time = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(at);
  if (map.files === null || map.files === undefined) return t("Last built {time}.", { time });
  const files = new Intl.NumberFormat(locale).format(map.files);
  return map.files === 1
    ? t("Last built {time} · 1 file.", { time })
    : t("Last built {time} · {files} files.", { time, files });
}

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

/** Resolves once no run of the project is in progress. */
export function whenMapIdle(runs: MapRuns, projectId: string): Promise<void> {
  return new Promise((resolve) => {
    const idle = () => !(runs.snapshot().get(projectId)?.action);
    if (idle()) {
      resolve();
      return;
    }
    const stop = runs.subscribe(() => {
      if (!idle()) return;
      stop();
      resolve();
    });
  });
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

/** How a Build, Refresh or Graphify check of one run ended, for whoever started it. */
export type MapEnd =
  /** `fresh`: the answer carried the stored map's facts, which core gives only for a map current for this checkout. */
  | { readonly kind: "done"; readonly changed: boolean; readonly fresh: boolean }
  | { readonly kind: "refused"; readonly code: string; readonly message: MessageId }
  | { readonly kind: "failed"; readonly error: ErrorDto }
  | { readonly kind: "cancelled" }
  | { readonly kind: "mismatch" };

/**
 * Starts one Impact Map run of one project, unless a run of that project is in progress (then it says false and
 * starts nothing). The run is written to `runs` under the project that asked, so the Impact Map card shows it
 * wherever it was started from, and `onEnd` hears how this run, and no other, ended.
 */
export function startMapRun(
  transport: Transport,
  runs: MapRuns,
  projectId: string,
  projectName: string,
  action: ImpactMapAction,
  onEnd?: (end: MapEnd) => void,
): boolean {
  const now = runs.snapshot().get(projectId) ?? IDLE;
  if (now.action) return false;
  const token = runs.nextToken();
  const current = () => runs.snapshot().get(projectId) ?? IDLE;
  const mine = () => current().token === token;
  const end = (change: Partial<MapRun>, settled: boolean, outcome: MapEnd) => {
    runs.patch(projectId, {
      action: null,
      taskId: null,
      cancelling: false,
      ...change,
      settles: current().settles + (settled ? 1 : 0),
    });
    onEnd?.(outcome);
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
  void (async () => {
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
          end({ message: null, problem: { error: event.data } }, true, { kind: "failed", error: event.data });
          return;
        }
        if (event.event === "cancelled") {
          end({ message: "The run stopped. OAH is checking the current map.", problem: null }, true, { kind: "cancelled" });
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
          }, false, { kind: "mismatch" });
          return;
        }
        if (event.data.refusal) {
          const known = REFUSALS[event.data.refusal];
          const message: MessageId = known ?? "OAH could not complete the Impact Map operation.";
          end({
            ...factsOf(event.data),
            message: null,
            problem: {
              error: { code: event.data.refusal, message, hint: null },
              message,
            },
          }, false, { kind: "refused", code: event.data.refusal, message });
          return;
        }
        end({
          ...factsOf(event.data),
          problem: null,
          message: action === "status"
            ? "Checked the local map and graph."
            : event.data.changed ? "Impact Map built." : "The Impact Map was already current.",
          ...(action === "refresh" ? { result: { changed: event.data.changed, at: Date.now() } } : null),
        }, true, { kind: "done", changed: event.data.changed, fresh: event.data.map !== null && event.data.map !== undefined });
      });
      if (mine() && current().action !== null) runs.patch(projectId, { taskId: id });
    } catch (err) {
      if (!mine() || current().action === null) return;
      const error = toErrorDto(err);
      end({ message: null, problem: { error } }, false, { kind: "failed", error });
    }
  })();
  return true;
}

/** Asks the runner of the project's run in progress to stop; its own terminal event still ends the run. */
export async function cancelMapRun(transport: Transport, runs: MapRuns, projectId: string): Promise<void> {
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

export function ImpactMapActions({
  transport,
  projectId,
  projectName,
  runs,
  hasMap,
  graphify = true,
  onSettled,
}: {
  transport: Transport;
  projectId: string;
  projectName: string;
  runs: MapRuns;
  hasMap: boolean;
  /** Whether the optional Graphify check sits under the action; a page of its own shows it beside the card's work. */
  graphify?: boolean;
  onSettled: () => void;
}) {
  const t = useT();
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

  const start = (action: ImpactMapAction) => {
    startMapRun(transport, runs, projectId, projectName, action);
  };
  const cancel = () => cancelMapRun(transport, runs, projectId);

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
      {graphify ? <GraphifyCheck transport={transport} projectId={projectId} projectName={projectName} runs={runs} /> : null}
    </div>
  );
}

/**
 * The optional Graphify check: whether an existing Graphify file matches this checkout. It shares the project's one
 * run with Build and Refresh, so only one of them runs at a time.
 */
export function GraphifyCheck({ transport, projectId, projectName, runs }: {
  transport: Transport;
  projectId: string;
  projectName: string;
  runs: MapRuns;
}) {
  const { locale, t } = useI18n();
  const graphTitle = useId();
  const run = useMapRun(runs, projectId);
  const busy = run.action !== null;
  return (
    <section className="tool-optional" aria-labelledby={graphTitle}>
      <h4 id={graphTitle}>{t("Graphify graph (optional)")}</h4>
      <p className="muted">
        {t("A Graphify graph is made with Graphify itself. The Impact Map is built and refreshed without one. This only checks whether an existing Graphify file matches this checkout.")}
      </p>
      <div className="tool-settings-actions">
        <button type="button" aria-disabled={busy} onClick={() => void startMapRun(transport, runs, projectId, projectName, "status")}>
          {t("Check Graphify")}
        </button>
      </div>
      {run.graph ? (
        <p className="tool-optional-result" data-graph={run.graph}>
          {t(GRAPH_STATUS[run.graph])}
          {run.graph === "absent" ? " " + t("The Impact Map does not need one.") : ""}
        </p>
      ) : null}
      {run.graph === "available" && run.graphSummary ? (
        <p className="tool-optional-result" data-graph-summary>
          {t("Verified graph: {nodes} nodes and {edges} edges.", {
            nodes: new Intl.NumberFormat(locale).format(run.graphSummary.nodes),
            edges: new Intl.NumberFormat(locale).format(run.graphSummary.edges),
          })}
        </p>
      ) : null}
    </section>
  );
}
