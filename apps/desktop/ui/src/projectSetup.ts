// 한국어: 프로젝트 준비 흐름 — 폴더 선택 창에서 고른 프로젝트는 먼저 디스크의 위키·영향 지도를 읽고, 준비가 안 된 것만 위키 설정·지도 만들기로 채운다. 저장된 활성 프로젝트를 되살릴 때는 읽기만 한다. 모든 요청과 결과는 현재 선택·실행 번호에 묶이고, 지난 선택의 결과로는 다음 단계를 시작하지 않는다.
import type { ErrorDto, ImpactMapAction, ProjectDto, ProjectKind, ProjectToolsDto, TaskEvent, WikiActionReq, WikiApplyDto } from "./contract";
import type { MessageId } from "./i18n";
import { REFUSALS, startMapRun, whenMapIdle, type MapEnd, type MapRuns } from "./project-impact-map";
import { gateOf, wikiApplyRequestFor } from "./project-wiki";
import { toErrorDto, type Transport } from "./transport/types";

export type StepStatus = "waiting" | "running" | "done" | "attention" | "unavailable";

/** What the wiki step's line says beside its status; the view also picks the step's one action from it. */
export type WikiNote =
  | "queued"
  | "reading"
  | "planning"
  | "writing"
  | "ready"
  | "nothing"
  | "created"
  | "choose"
  | "configured-missing"
  | "unavailable"
  | "truncated"
  | "settings-error"
  | "upgrade"
  | "blocked"
  | "backup-conflict"
  | "partial"
  | "stale"
  | "cancelled"
  | "read-error"
  | "plan-error"
  | "apply-error"
  | "mismatch"
  | "interrupted"
  /** Restored without the folder picker: no wiki yet, and nothing was written. */
  | "not-prepared"
  /** Restored without the folder picker: some standard files are missing, and nothing was written. */
  | "incomplete";

export type MapNote =
  | "after-wiki"
  | "queued"
  | "running"
  | "built"
  | "current"
  | "no-git"
  | "no-commit"
  | "refused"
  | "failed"
  | "cancelled"
  | "mismatch"
  | "interrupted"
  /** Reading the project's map card and the stored map's status; nothing is built. */
  | "checking"
  /** The status check found the stored map current for this checkout. */
  | "stored-current"
  /** A map file is stored, but the status check did not find it current. */
  | "stale"
  /** No map has been built for this checkout. */
  | "missing"
  /** The project's files could not tell; the status check did not find a current map. */
  | "unconfirmed";

export interface Step<N> {
  readonly status: StepStatus;
  readonly note: N;
  readonly error: ErrorDto | null;
  /** The app's own sentence for a map refusal. */
  readonly message?: MessageId | null;
  /** Files the wiki setup created. */
  readonly created?: number;
}

/** One project's preparation: which run it is, whether that run still works, and where each step stands. */
export interface Preparation {
  readonly projectId: string;
  readonly projectName: string;
  readonly kind: ProjectKind;
  /** Tells one run from the next; a step of an older run changes nothing. */
  readonly run: number;
  /** The selection the run was started under; another selection, even of the same project again, is not it. */
  readonly generation: number;
  /** `inspect` only reads what is on disk; `prepare` may also write the wiki's missing files and build the map. */
  readonly mode: "prepare" | "inspect";
  readonly active: boolean;
  readonly wiki: Step<WikiNote>;
  readonly map: Step<MapNote>;
}

export type Overall = "none" | "checking" | "running" | "attention" | "ready" | "ready-no-map" | "stopped";

export function overallOf(prep: Preparation | undefined): Overall {
  if (!prep) return "none";
  if (prep.active) return prep.mode === "inspect" ? "checking" : "running";
  if (prep.wiki.status === "waiting" && prep.wiki.note === "not-prepared") return "none";
  if (prep.wiki.status === "attention" || prep.map.status === "attention") return "attention";
  if (prep.wiki.status === "done" && prep.map.status === "done") return "ready";
  if (prep.wiki.status === "done" && prep.map.status === "unavailable") return "ready-no-map";
  return "stopped";
}

export interface ProjectSetup {
  snapshot(): ReadonlyMap<string, Preparation>;
  subscribe(listener: () => void): () => void;
  /** The project on screen now. Another project, or the same one after another, is a new selection. */
  select(projectId: string | null): void;
  /**
   * A project chosen in the folder picker: it becomes the selection and its preparation starts. What is already on
   * disk is read first: a ready wiki is not written again and a current map is not rebuilt; a stored map that is not
   * current is reported for an explicit refresh.
   */
  pick(project: ProjectDto): void;
  /**
   * The selected project shown without the folder picker, such as the saved project the app opens with: its wiki and
   * Impact Map are read as they are on disk. Nothing is written or built; what is missing keeps its explicit action.
   */
  restore(project: ProjectDto): void;
  /** Prepare or Try Again for the selected project; nothing starts while a run of it is in progress. */
  start(project: ProjectDto): void;
  /** Try the map step again after the wiki step is complete. */
  retryMap(projectId: string): void;
  /**
   * The manual wiki panel finished an apply: a run that waited on the wiki goes on, once. A setup that completed
   * leads to the map; a copy only certifies the files it copied, so the wiki is checked again first.
   */
  resume(projectId: string, result: WikiApplyDto): void;
}

/**
 * What one run does. The wiki is prepared (its missing standard files may be written), only read, or left as it is.
 * The map is refreshed (it may be built), only read, or read and built only when it is confirmed that none is stored.
 */
interface Plan {
  readonly wiki: "prepare" | "inspect" | "skip";
  readonly map: "refresh" | "inspect" | "inspect-or-build";
}
/** Prepare This Project, Try Again, and a wiki the panel finished: the wiki and a map refresh. */
const PREPARE: Plan = { wiki: "prepare", map: "refresh" };
/** A folder pick: anything not prepared yet is prepared, and a map already stored is only read. */
const PICK: Plan = { wiki: "prepare", map: "inspect-or-build" };
/** The selected project shown without the folder picker: only reads. */
const RESTORE: Plan = { wiki: "inspect", map: "inspect" };
/** The map step alone, after the wiki step is complete. */
const MAP_ONLY: Plan = { wiki: "skip", map: "refresh" };

/** The codes that mean the plan no longer matches the project. */
const STALE_CODES = new Set(["OAH_PLAN_STALE", "OAH_CONFIG_CHANGED", "OAH_CONFIG_UPGRADE_REQUIRED"]);
const SETUP: WikiActionReq = { action: "setup", selected: null, today: null };
/** Refusals that mean this checkout cannot have a map yet; the project stays usable without one. */
const NOT_YET: Partial<Record<string, MapNote>> = { OAH_IMPACT_NO_COMMIT: "no-commit" };

/** What a run needs to know of its project: which one, its folder name, and whether it is a Git work tree. */
interface Target {
  readonly id: string;
  readonly name: string;
  readonly kind: ProjectKind;
}

const targetOf = (project: ProjectDto): Target => ({ id: project.id, name: projectNameOf(project), kind: project.kind });

const mismatch = (): ErrorDto => ({
  code: "UI_PROJECT_CHANGED",
  message: "The answer was for another project or plan, so it was not used.",
  hint: null,
});

export function createProjectSetup(transport: Transport, runs: MapRuns): ProjectSetup {
  let entries: ReadonlyMap<string, Preparation> = new Map();
  const listeners = new Set<() => void>();
  let selection: { projectId: string | null; generation: number } = { projectId: null, generation: 0 };
  let counter = 0;
  /** Native work of a project still in flight, from any run; a new run of that project waits for it first. */
  const pending = new Map<string, Promise<unknown>>();

  const emit = () => listeners.forEach((listener) => listener());
  const put = (prep: Preparation) => {
    entries = new Map(entries).set(prep.projectId, prep);
    emit();
  };
  /** Changes the entry only while it is still this run's. */
  const update = (projectId: string, run: number, change: (prep: Preparation) => Partial<Preparation>) => {
    const now = entries.get(projectId);
    if (!now || now.run !== run) return;
    put({ ...now, ...change(now) });
  };
  const track = <T,>(projectId: string, work: Promise<T>): Promise<T> => {
    const settled = work.then(
      () => undefined,
      () => undefined,
    );
    pending.set(projectId, settled);
    void settled.then(() => {
      if (pending.get(projectId) === settled) pending.delete(projectId);
    });
    return work;
  };

  const select = (projectId: string | null) => {
    if (projectId === selection.projectId) return;
    selection = { projectId, generation: selection.generation + 1 };
    emit();
  };

  /** Runs the steps of one run as `steps` says; every await is followed by a check that the run is still current. */
  const drive = async (project: Target, run: number, generation: number, steps: Plan) => {
    const id = project.id;
    const live = () =>
      selection.projectId === id && selection.generation === generation && entries.get(id)?.run === run;
    /** The selection moved on: what was in progress is shown as stopped, and nothing more starts. */
    const interrupt = () => {
      update(id, run, (now) => ({
        active: false,
        wiki: now.wiki.status === "running" ? { status: "waiting", note: "interrupted", error: null } : now.wiki,
        map: now.map.status === "running" ? { status: "waiting", note: "interrupted", error: null } : now.map,
      }));
    };
    const wiki = (step: Step<WikiNote>, done = false) =>
      update(id, run, () => ({ wiki: step, ...(done ? {} : step.status === "running" ? {} : { active: false }) }));
    const map = (step: Step<MapNote>) => update(id, run, () => ({ map: step, ...(step.status === "running" ? {} : { active: false }) }));
    const attention = (note: WikiNote, error: ErrorDto | null = null) => {
      wiki({ status: "attention", note, error });
      return false;
    };

    const earlier = pending.get(id);
    if (earlier) {
      if (steps.wiki !== "skip") wiki({ status: "running", note: "queued", error: null });
      else map({ status: "running", note: "queued", error: null });
      await earlier;
      if (!live()) return interrupt();
    }

    const wikiStep = async (): Promise<boolean | null> => {
      wiki({ status: "running", note: "reading", error: null });
      let overview;
      try {
        overview = await track(id, transport.projectWikiOverview({ project_id: id, input: {} }));
      } catch (raw) {
        if (!live()) return null;
        return attention("read-error", toErrorDto(raw));
      }
      if (!live()) return null;
      if (overview.project_id !== id) return attention("mismatch", mismatch());
      if (overview.settings_error) return attention("settings-error", overview.settings_error);
      const { target } = overview;
      switch (target.state) {
        case "ready":
          wiki({ status: "done", note: "ready", error: null }, true);
          return true;
        case "choose":
          return attention("choose");
        case "configured-missing":
          return attention("configured-missing");
        case "unavailable":
          return attention("unavailable", target.error);
        case "none":
          // A search that stopped early may have missed the wiki: no folder is made in its place.
          if (overview.truncated) return attention("truncated");
          break;
        case "incomplete":
          if (target.dir === null) return attention("unavailable", target.error);
          // Found by a search that stopped early and named by no setting: another folder may be the wiki.
          if (overview.truncated && overview.configured?.explicit !== true) return attention("truncated");
          break;
      }
      // A standard wiki path that cannot be used may hold the wiki: unless a setting names a folder, nothing is planned.
      const [problem] = overview.problems;
      if (problem && overview.configured?.explicit !== true) return attention("unavailable", problem.error);
      // Read only: what is not there yet is said, and the explicit Prepare This Project writes it.
      if (steps.wiki === "inspect") {
        if (target.state === "none") {
          wiki({ status: "waiting", note: "not-prepared", error: null });
          return false;
        }
        return attention("incomplete");
      }
      wiki({ status: "running", note: "planning", error: null });
      let plan;
      try {
        plan = await track(id, transport.projectWikiPlan({ project_id: id, input: SETUP }));
      } catch (raw) {
        if (!live()) return null;
        return attention("plan-error", toErrorDto(raw));
      }
      if (!live()) return null;
      if (plan.project_id !== id || plan.action !== "setup") return attention("mismatch", mismatch());
      const gate = gateOf(plan);
      if (gate === "blocked") return attention("blocked");
      if (gate === "backup-conflict") return attention("backup-conflict");
      // An upgrade is reviewed and approved by a person in the wiki panel; it is never approved here.
      if (plan.settings?.upgrade) return attention("upgrade");
      if (gate === "nothing") {
        wiki({ status: "done", note: "nothing", error: null }, true);
        return true;
      }
      const input = wikiApplyRequestFor({ request: SETUP, plan, acknowledged: false });
      wiki({ status: "running", note: "writing", error: null });
      let terminal: TaskEvent<WikiApplyDto>;
      try {
        terminal = await track(
          id,
          new Promise<TaskEvent<WikiApplyDto>>((resolve, reject) => {
            transport
              .startProjectWikiApply({ project_id: id, input }, (event) => {
                if (event.event !== "progress") resolve(event);
              })
              .catch(reject);
          }),
        );
      } catch (raw) {
        if (!live()) return null;
        return attention("apply-error", toErrorDto(raw));
      }
      if (!live()) return null;
      if (terminal.event === "cancelled") return attention("cancelled");
      if (terminal.event === "failed") {
        return attention(STALE_CODES.has(terminal.data.code) ? "stale" : "apply-error", terminal.data);
      }
      if (terminal.event !== "done") return attention("apply-error");
      const result = terminal.data;
      if (result.project_id !== id || result.plan_id !== input.plan_id || result.action !== "setup") {
        return attention("mismatch", mismatch());
      }
      // Files written but not every one, or the setting not saved: never shown as complete.
      if (!result.complete) return attention("partial", result.stop ?? result.settings.error);
      wiki({ status: "done", note: "created", error: null, created: result.counts.created }, true);
      return true;
    };

    /** One run of the map action after any run already in progress; `null` once the selection moved on. */
    const runMap = async (action: ImpactMapAction, note: MapNote): Promise<MapEnd | null | undefined> => {
      for (let attempt = 0; attempt < 2; attempt += 1) {
        if (runs.snapshot().get(id)?.action) {
          // A run started from the Impact Map card is in progress: this one starts after it, not beside it.
          map({ status: "running", note: "queued", error: null });
          await whenMapIdle(runs, id);
          if (!live()) return null;
        }
        map({ status: "running", note, error: null });
        const end = await track(
          id,
          new Promise<MapEnd | null>((resolve) => {
            if (!startMapRun(transport, runs, id, project.name, action, resolve)) resolve(null);
          }),
        );
        if (!live()) return null;
        if (end !== null) return end;
      }
      return undefined;
    };

    /** How a run that did not end `done` leaves the step. */
    const settle = (end: Exclude<MapEnd, { kind: "done" }> | undefined) => {
      if (end === undefined) {
        map({ status: "attention", note: "failed", error: null });
        return;
      }
      switch (end.kind) {
        case "refused": {
          const later = NOT_YET[end.code];
          map(later
            ? { status: "unavailable", note: later, error: null, message: end.message }
            : { status: "attention", note: "refused", error: { code: end.code, message: end.message, hint: null }, message: end.message });
          return;
        }
        case "failed":
          map({ status: "attention", note: "failed", error: end.error });
          return;
        case "cancelled":
          map({ status: "attention", note: "cancelled", error: null });
          return;
        case "mismatch":
          map({ status: "attention", note: "mismatch", error: null });
          return;
      }
    };

    /** Builds the map, or brings the stored one up to date. */
    const refreshStep = async (): Promise<void> => {
      if (project.kind === "folder") {
        map({ status: "unavailable", note: "no-git", error: null });
        return;
      }
      const end = await runMap("refresh", "running");
      if (end === null) return interrupt();
      if (end?.kind === "done") {
        map({ status: "done", note: end.changed ? "built" : "current", error: null });
        return;
      }
      settle(end);
    };

    /**
     * Reads where the stored map stands: the project's map card, then, for a stored map, the runner's read-only status.
     * A current map is done without a rebuild. With `build`, a checkout whose card confirms that no map is stored gets
     * its first build; a map that is not current, or that nothing confirms either way, is reported, never rebuilt here.
     */
    const inspectStep = async (build: boolean): Promise<void> => {
      if (project.kind === "folder") {
        map({ status: "unavailable", note: "no-git", error: null });
        return;
      }
      map({ status: "running", note: "checking", error: null });
      let tools: ProjectToolsDto;
      try {
        tools = await track(id, transport.projectToolsStatus({ project_id: id, input: {} }));
      } catch (raw) {
        if (!live()) return interrupt();
        map({ status: "attention", note: "failed", error: toErrorDto(raw) });
        return;
      }
      if (!live()) return interrupt();
      if (tools.project_id !== id) {
        map({ status: "attention", note: "mismatch", error: mismatch() });
        return;
      }
      // No Impact Map card in the answer tells nothing, so it counts as unknown.
      const card = tools.tools.find((tool) => tool.id === "impact-map")?.state ?? "unknown";
      if (card !== "map-found" && card !== "unknown") {
        // Only the `ready` card confirms that Git tracks files here and no map is stored.
        if (build && card === "ready") return refreshStep();
        if (card === "no-git") map({ status: "unavailable", note: "no-git", error: null });
        else if (card === "no-commit") {
          map({ status: "unavailable", note: "no-commit", error: null, message: REFUSALS.OAH_IMPACT_NO_COMMIT ?? null });
        } else map({ status: "attention", note: "missing", error: null });
        return;
      }
      const end = await runMap("status", "checking");
      if (end === null) return interrupt();
      if (end?.kind === "done") {
        if (end.fresh) {
          map({ status: "done", note: "stored-current", error: null });
          return;
        }
        map({ status: "attention", note: card === "map-found" ? "stale" : "unconfirmed", error: null });
        return;
      }
      settle(end);
    };

    if (steps.wiki !== "skip") {
      const ready = await wikiStep();
      if (ready === null) return interrupt();
      if (!ready) return;
      if (!live()) return interrupt();
    }
    if (steps.map === "refresh") await refreshStep();
    else await inspectStep(steps.map === "inspect-or-build");
  };

  const begin = (project: Target, plan: Plan, base?: Preparation) => {
    const run = ++counter;
    const generation = selection.generation;
    const mapFirst = plan.wiki === "skip";
    put({
      projectId: project.id,
      projectName: project.name,
      kind: project.kind,
      run,
      generation,
      mode: plan.wiki === "inspect" ? "inspect" : "prepare",
      active: true,
      wiki: !mapFirst || !base ? { status: "running", note: "reading", error: null } : base.wiki,
      map: { status: mapFirst ? "running" : "waiting", note: mapFirst ? "running" : "after-wiki", error: null },
    });
    void drive(project, run, generation, plan);
  };

  /** A run of this selection is still working; a run of an earlier selection no longer counts. */
  const busy = (prep: Preparation | undefined) => prep?.active === true && prep.generation === selection.generation;

  const again = (prep: Preparation): Target => ({ id: prep.projectId, name: prep.projectName, kind: prep.kind });

  const setup: ProjectSetup = {
    snapshot: () => entries,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    select,
    pick(project) {
      select(project.id);
      if (busy(entries.get(project.id))) return;
      begin(targetOf(project), PICK);
    },
    restore(project) {
      if (selection.projectId !== project.id || busy(entries.get(project.id))) return;
      begin(targetOf(project), RESTORE);
    },
    start(project) {
      if (selection.projectId !== project.id) return;
      if (busy(entries.get(project.id))) return;
      begin(targetOf(project), PREPARE);
    },
    retryMap(projectId) {
      const now = entries.get(projectId);
      if (!now || busy(now) || selection.projectId !== projectId) return;
      if (now.wiki.status !== "done" || (now.map.status !== "attention" && now.map.status !== "unavailable")) return;
      begin(again(now), MAP_ONLY, now);
    },
    resume(projectId, result) {
      const now = entries.get(projectId);
      if (!now || busy(now) || selection.projectId !== projectId || now.wiki.status !== "attention") return;
      if (result.project_id !== projectId || !result.complete) return;
      if (result.action !== "setup") {
        begin(again(now), PREPARE);
        return;
      }
      begin(again(now), MAP_ONLY, { ...now, wiki: { status: "done", note: "created", error: null, created: result.counts.created } });
    },
  };

  // A Build or Refresh from the Impact Map card that ends well settles a map step that needed attention.
  let seen = new Map<string, unknown>();
  runs.subscribe(() => {
    const all = runs.snapshot();
    const before = seen;
    seen = new Map(Array.from(all, ([id, run]) => [id, run.result]));
    for (const [id, run] of all) {
      if (!run.result || before.get(id) === run.result) continue;
      const now = entries.get(id);
      if (!now || now.active || now.wiki.status !== "done") continue;
      if (now.map.status !== "attention" && now.map.status !== "unavailable") continue;
      put({ ...now, map: { status: "done", note: run.result.changed ? "built" : "current", error: null } });
    }
  });

  return setup;
}

/** The folder name the app shows for a project. */
export function projectNameOf(project: Pick<ProjectDto, "root">): string {
  const parts = project.root.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? project.root;
}
