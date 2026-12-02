// 한국어: 프로젝트 준비 흐름 — 폴더 선택 창에서 고른 프로젝트에 검증된 위키 설정, 그다음 오프라인 영향 지도 새로 고침을 차례로 한 번 돌린다. 모든 요청과 결과는 현재 선택·실행 번호에 묶이고, 지난 선택의 결과로는 다음 단계를 시작하지 않는다.
import type { ErrorDto, ProjectDto, ProjectKind, TaskEvent, WikiActionReq, WikiApplyDto } from "./contract";
import type { MessageId } from "./i18n";
import { startMapRun, whenMapIdle, type MapEnd, type MapRuns } from "./project-impact-map";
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
  | "interrupted";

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
  | "interrupted";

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
  readonly active: boolean;
  readonly wiki: Step<WikiNote>;
  readonly map: Step<MapNote>;
}

export type Overall = "none" | "running" | "attention" | "ready" | "ready-no-map" | "stopped";

export function overallOf(prep: Preparation | undefined): Overall {
  if (!prep) return "none";
  if (prep.active) return "running";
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
  /** A project chosen in the folder picker: it becomes the selection and its preparation starts. */
  pick(project: ProjectDto): void;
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

  /** Runs the steps of one run from `from`; every await is followed by a check that the run is still current. */
  const drive = async (project: Target, run: number, generation: number, from: "wiki" | "map") => {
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
      if (from === "wiki") wiki({ status: "running", note: "queued", error: null });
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

    const mapStep = async (): Promise<void> => {
      if (project.kind === "folder") {
        map({ status: "unavailable", note: "no-git", error: null });
        return;
      }
      for (let attempt = 0; attempt < 2; attempt += 1) {
        if (runs.snapshot().get(id)?.action) {
          // A run started from the Impact Map card is in progress: this one starts after it, not beside it.
          map({ status: "running", note: "queued", error: null });
          await whenMapIdle(runs, id);
          if (!live()) return interrupt();
        }
        map({ status: "running", note: "running", error: null });
        let started = true;
        const end = await track(
          id,
          new Promise<MapEnd | null>((resolve) => {
            started = startMapRun(transport, runs, id, project.name, "refresh", resolve);
            if (!started) resolve(null);
          }),
        );
        if (!live()) return interrupt();
        if (end === null) continue;
        switch (end.kind) {
          case "done":
            map({ status: "done", note: end.changed ? "built" : "current", error: null });
            return;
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
      }
      map({ status: "attention", note: "failed", error: null });
    };

    if (from === "wiki") {
      const ready = await wikiStep();
      if (ready === null) return interrupt();
      if (!ready) return;
      if (!live()) return interrupt();
    }
    await mapStep();
  };

  const begin = (project: Target, from: "wiki" | "map", base?: Preparation) => {
    const run = ++counter;
    const generation = selection.generation;
    put({
      projectId: project.id,
      projectName: project.name,
      kind: project.kind,
      run,
      generation,
      active: true,
      wiki: from === "wiki" || !base ? { status: "running", note: "reading", error: null } : base.wiki,
      map: { status: from === "map" ? "running" : "waiting", note: from === "map" ? "running" : "after-wiki", error: null },
    });
    void drive(project, run, generation, from);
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
      setup.start(project);
    },
    start(project) {
      if (selection.projectId !== project.id) return;
      if (busy(entries.get(project.id))) return;
      begin(targetOf(project), "wiki");
    },
    retryMap(projectId) {
      const now = entries.get(projectId);
      if (!now || busy(now) || selection.projectId !== projectId) return;
      if (now.wiki.status !== "done" || (now.map.status !== "attention" && now.map.status !== "unavailable")) return;
      begin(again(now), "map", now);
    },
    resume(projectId, result) {
      const now = entries.get(projectId);
      if (!now || busy(now) || selection.projectId !== projectId || now.wiki.status !== "attention") return;
      if (result.project_id !== projectId || !result.complete) return;
      if (result.action !== "setup") {
        begin(again(now), "wiki");
        return;
      }
      begin(again(now), "map", { ...now, wiki: { status: "done", note: "created", error: null, created: result.counts.created } });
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
