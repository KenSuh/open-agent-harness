// 한국어: 프로젝트 준비 흐름 테스트 — 폴더 선택으로만 시작하고, 준비된 위키와 최신 지도는 쓰지 않으며, 막힌 위키·부분 실패·다시 시도·선택 전환(A → B → A)·같은 프로젝트 재읽기에서 자동 호출이 겹치지 않는지 본다 (독립 테스트 전송 계층).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ImpactMapRunDto, ImpactMapRunReq, ProjectDto, ProjectWikiDto, TaskEvent, WikiPlanDto, WorkflowProjectReq } from "../src/contract";
import { button, click, emit, mount, projectButton, unmount } from "./support/dom";
import { createFakeTransport, sampleProject, sampleProjectTools, sampleSettings, sampleWiki, type FakeTransport } from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

const AUTO = new Set(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply", "start_impact_map"]);
const autoCalls = (t: FakeTransport) => t.calls.filter((call) => AUTO.has(call));
const count = (t: FakeTransport, name: string) => t.calls.filter((call) => call === name).length;
const secondProject: ProjectDto = { ...sampleProject, id: "second-project", root: "/example/second" };

const overview = (base: ProjectWikiDto) => async ({ project_id }: WorkflowProjectReq) => ({ ...base, project_id });
/** A setup plan without a settings upgrade: four missing standard files and nothing else. */
const planWithoutUpgrade = (project_id: string): WikiPlanDto => ({ ...sampleWiki.planSetup, project_id, settings: null });
const applyDone = (project_id: string, extra: object = {}) => ({ ...sampleWiki.applyDone, project_id, ...extra });

/** Holds every Impact Map run so a test decides how and when each ends. */
function heldMaps(t: FakeTransport) {
  const runs: { req: WorkflowProjectReq<ImpactMapRunReq>; send: (event: TaskEvent<ImpactMapRunDto>) => void }[] = [];
  t.override.startImpactMap = async (req, onEvent) => {
    runs.push({ req, send: onEvent });
    return `impact-${runs.length}`;
  };
  const done = (index: number, changed = true) => {
    const run = runs[index]!;
    run.send({ event: "done", data: { project_id: run.req.project_id, action: run.req.input.action, changed, graph: "absent", refusal: null } });
  };
  return { runs, done };
}

function step(id: "wiki" | "impact-map"): HTMLElement {
  const found = document.querySelector<HTMLElement>(`.prep-step[data-step="${id}"]`);
  if (!found) throw new Error(`no step ${id}`);
  return found;
}
const status = (id: "wiki" | "impact-map") => step(id).querySelector(".prep-step-status")?.textContent;
const detail = (id: "wiki" | "impact-map") => step(id).querySelector(".prep-step-detail")?.textContent;
const titlebar = () => document.querySelector(".prep-status")?.textContent ?? null;
const pageTitle = () => document.querySelector("h1")?.textContent;

async function openApp(t: FakeTransport) {
  await mount(<App transport={t} />);
  return t;
}

describe("Project preparation (standalone test transport)", () => {
  it("starts on an explicit folder pick: the wiki setup first, then one offline map refresh, and keeps the current page", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewNone);
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    expect(autoCalls(t)).toEqual([]);
    await click(projectButton());
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply"]);
    // The plan is asked for without a chosen folder, and applied with its own ID and date, never with an upgrade approval.
    expect(t.wikiPlanRequests.map((req) => req.input)).toEqual([{ action: "setup", selected: null, today: null }]);
    expect(t.wikiApplyRequests).toEqual([{
      project_id: sampleProject.id,
      input: { request: { action: "setup", selected: null, today: sampleWiki.planSetup.today }, plan_id: sampleWiki.planSetup.plan_id },
    }]);
    expect(titlebar()).toBe("…Preparing…");
    expect(maps.runs).toHaveLength(0);
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }));
    expect(maps.runs.map((run) => run.req)).toEqual([{ project_id: sampleProject.id, input: { action: "refresh" } }]);
    await emit(() => maps.done(0, true));
    expect(titlebar()).toBe("✓Prepared");
    // Opening a project leaves the person where they were.
    expect(pageTitle()).toBe("Find Skills & Plugins");
    await click(document.querySelector<HTMLElement>(".prep-status")!);
    expect(pageTitle()).toBe("Project Tools");
    expect(status("wiki")).toBe("Complete");
    expect(detail("wiki")).toBe("Added 4 missing standard files. Existing notes were not changed.");
    expect(status("impact-map")).toBe("Complete");
    expect(detail("impact-map")).toBe("The Impact Map was built for this checkout.");
    // Nothing optional ran: no index, Graphify or Jev action, and no second map run.
    expect(t.wikiIndexRequests).toEqual([]);
    expect(t.jevRequests).toEqual([]);
    expect(maps.runs).toHaveLength(1);
  });

  it("skips every write for a ready wiki and reports a map that was already current", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "start_impact_map"]);
    await emit(() => maps.done(0, false));
    await click(button("Project Tools"));
    expect(detail("wiki")).toBe("The wiki has every standard file. Nothing was written.");
    expect(detail("impact-map")).toBe("The Impact Map was already current. Nothing was rebuilt.");
    expect(t.wikiPlanRequests).toEqual([]);
    expect(t.wikiApplyRequests).toEqual([]);
    expect(titlebar()).toBe("✓Prepared");
  });

  it("never starts on mount, page changes, Check Again, a scan reread or a cancelled picker", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    heldMaps(t);
    await openApp(t);
    await click(button("Project Tools"));
    await click(button("Check Again"));
    await emit(() => t.emitScan({ scope: "all", keys: [] }));
    await click(button("Team Workflow"));
    await click(button("Project Tools"));
    t.override.projectOpenDialog = async () => null;
    await click(projectButton());
    // The import's read-only check of the wiki may run when the page opens; nothing of the preparation does.
    expect(autoCalls(t).filter((call) => call !== "project_wiki_overview")).toEqual([]);
    expect(titlebar()).toBe("○Not prepared yet");
    expect(status("wiki")).toBe("Waiting");
    // An explicit Prepare is the other way to start it.
    const seen = autoCalls(t).length;
    await click(button("Prepare This Project"));
    expect(autoCalls(t).slice(seen)).toEqual(["project_wiki_overview", "start_impact_map"]);
  });

  it("does not repeat automatic calls for same-project scans, page changes or another pick while it runs or after it settles", async () => {
    // The project is current at start, as core's scan rereads report it; only the pick below starts preparation.
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectWikiOverview = overview(sampleWiki.overviewNone);
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await emit(() => t.emitScan({ scope: "config", keys: [] }));
    await click(button("Project Tools"));
    await click(button("Settings"));
    await click(projectButton()); // the same project again while it runs
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply"]);
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }));
    await emit(() => maps.done(0));
    await emit(() => t.emitScan({ scope: "all", keys: [] }));
    await click(button("Project Tools"));
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply", "start_impact_map"]);
  });

  it("waits on an ambiguous wiki, lets the wiki panel resolve it, then goes on to the map once", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewChoose);
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(autoCalls(t)).toEqual(["project_wiki_overview"]);
    await click(button("Project Tools"));
    expect(status("wiki")).toBe("Needs attention");
    expect(detail("wiki")).toBe("More than one folder looks like the wiki. Choose one in the wiki panel.");
    expect(status("impact-map")).toBe("Waiting");
    expect(detail("impact-map")).toBe("Waits until the wiki step is resolved.");
    expect(titlebar()).toBe("!Needs attention");
    await click(button("Open the Wiki Panel"));
    const more = document.querySelector<HTMLDetailsElement>(".project-tools-more")!;
    expect(more.open).toBe(true);
    expect(document.activeElement?.classList.contains("wiki-panel")).toBe(true);
    await click(document.querySelector<HTMLInputElement>('input[name="project-wiki-folder"][value="wiki"]')!);
    await click(button("Preview Setup"));
    expect(t.wikiPlanRequests.map((req) => req.input)).toEqual([{ action: "setup", selected: "wiki", today: null }]);
    await click(button("Create 4 Files"));
    expect(maps.runs).toHaveLength(0);
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }));
    expect(maps.runs.map((run) => run.req.input.action)).toEqual(["refresh"]);
    await emit(() => maps.done(0));
    expect(status("wiki")).toBe("Complete");
    expect(status("impact-map")).toBe("Complete");
    // A second manual apply does not start the map again.
    await click(button("Back to the Wiki Overview"));
    expect(maps.runs).toHaveLength(1);
  });

  it("keeps the wiki panel, its result and focus through the scan that follows a manual recovery", async () => {
    // Core rereads the project after a wiki apply: the same project at a new revision must not close the panel.
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectWikiOverview = overview(sampleWiki.overviewChoose);
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await click(button("Project Tools"));
    await click(button("Open the Wiki Panel"));
    await click(document.querySelector<HTMLInputElement>('input[name="project-wiki-folder"][value="wiki"]')!);
    await click(button("Preview Setup"));
    await click(button("Create 4 Files"));
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }));
    expect(maps.runs).toHaveLength(1);
    const back = button("Back to the Wiki Overview");
    back.focus();
    const statusReads = count(t, "project_tools_status");
    await emit(() => t.emitScan({ scope: "all", keys: [] }));
    expect(document.querySelector(".wiki-panel")).not.toBeNull();
    expect(button("Back to the Wiki Overview")).toBe(back);
    expect(document.activeElement).toBe(back);
    // The new revision only reads the tool status again; it starts no further preparation.
    expect(count(t, "project_tools_status")).toBe(statusReads + 1);
    expect(maps.runs).toHaveLength(1);
    expect(t.wikiApplyRequests).toHaveLength(1);
  });

  it("leaves an approval-required upgrade, a blocked plan, a missing configured folder and a cut-short search to the person", async () => {
    const cases: Array<[string, (t: FakeTransport) => void, string]> = [
      ["upgrade", () => undefined, "Setup would also upgrade the settings file. Review and approve it in the wiki panel."],
      ["blocked", (t) => {
        t.override.projectWikiPlan = async ({ project_id }) => ({
          ...planWithoutUpgrade(project_id),
          files: [{ path: "index.md", action: "blocked", bytes: null }],
        });
      }, "Something in the project blocks the setup. Review the plan in the wiki panel."],
      ["configured-missing", (t) => {
        t.override.projectWikiOverview = overview({ ...sampleWiki.overviewNone, target: { ...sampleWiki.overviewNone.target, state: "configured-missing", dir: null } });
      }, "The settings name a wiki folder that is not in the project. Choose a folder or change the setting in the wiki panel."],
      ["truncated", (t) => {
        t.override.projectWikiOverview = overview({ ...sampleWiki.overviewNone, truncated: true });
      }, "The project has too many folders to be sure there is no wiki. Choose the folder in the wiki panel."],
      ["truncated incomplete without an explicit setting", (t) => {
        t.override.projectWikiOverview = overview({
          ...sampleWiki.overviewNone,
          truncated: true,
          configured: { dir: "docs/wiki", explicit: false },
          candidates: [{ dir: "docs/wiki", standard: true, obsidian: false, index: true, log: false }],
          target: { state: "incomplete", dir: "docs/wiki", creates: 3, sets_dir: true, error: null },
        });
      }, "The project has too many folders to be sure there is no wiki. Choose the folder in the wiki panel."],
    ];
    for (const [name, arrange, text] of cases) {
      const t = createFakeTransport();
      t.override.projectWikiOverview = overview(sampleWiki.overviewNone);
      arrange(t);
      await openApp(t);
      await click(projectButton());
      await click(button("Project Tools"));
      expect(detail("wiki"), name).toBe(text);
      expect(button("Open the Wiki Panel"), name).toBeTruthy();
      expect(t.wikiApplyRequests, name).toEqual([]);
      expect(count(t, "start_impact_map"), name).toBe(0);
      await unmount();
    }
  });

  it("writes nothing when a standard wiki path cannot be used and no setting names a folder", async () => {
    const unusable = { code: "OAH_WIKI_PATH_UNSAFE", message: "The wiki folder is a link.", hint: null };
    const problems = [{ dir: "wiki", error: unusable }];
    const targets: ProjectWikiDto["target"][] = [
      sampleWiki.overviewNone.target,
      { state: "incomplete", dir: "notes", creates: 3, sets_dir: true, error: null },
    ];
    for (const target of targets) {
      const t = createFakeTransport();
      t.override.projectWikiOverview = overview({ ...sampleWiki.overviewNone, problems, target });
      t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
      await openApp(t);
      await click(projectButton());
      await click(button("Project Tools"));
      expect(status("wiki"), target.state).toBe("Needs attention");
      expect(step("wiki").querySelector(".prep-step-error")?.textContent, target.state).toBe(
        "OAH_WIKI_PATH_UNSAFE: The wiki folder is a link.",
      );
      expect(button("Open the Wiki Panel"), target.state).toBeTruthy();
      expect(autoCalls(t), target.state).toEqual(["project_wiki_overview"]);
      await unmount();
    }

    // A folder the settings name explicitly is the person's choice: another standard path's problem does not stop it.
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview({
      ...sampleWiki.overviewNone,
      problems,
      configured: { dir: "notes", explicit: true },
      target: { state: "incomplete", dir: "notes", creates: 3, sets_dir: false, error: null },
    });
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply"]);
  });

  it("sets up a truncated search's incomplete folder when the settings name it explicitly", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview({
      ...sampleWiki.overviewNone,
      truncated: true,
      configured: { dir: "docs/wiki", explicit: true },
      target: { state: "incomplete", dir: "docs/wiki", creates: 3, sets_dir: false, error: null },
    });
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply"]);
  });

  it("checks the wiki again after a manual copy before it goes on to the map", async () => {
    const t = createFakeTransport();
    const incomplete: ProjectWikiDto = {
      ...sampleWiki.overviewNone,
      configured: { dir: "docs/wiki", explicit: true },
      candidates: [{ dir: "docs/wiki", standard: true, obsidian: false, index: false, log: false }],
      target: { state: "incomplete", dir: "docs/wiki", creates: 4, sets_dir: false, error: null },
    };
    let copied = false;
    t.override.projectWikiOverview = async ({ project_id }) => ({ ...(copied ? incomplete : sampleWiki.overviewChoose), project_id });
    const copyPlan = { ...sampleWiki.planCopy, settings: null, blocked: [], blocked_total: 0 };
    t.override.projectWikiPlan = async ({ project_id, input }) =>
      input.action === "copy" ? { ...copyPlan, project_id } : planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await click(button("Project Tools"));
    await click(button("Open the Wiki Panel"));
    await click(document.querySelector<HTMLInputElement>('input[name="project-wiki-folder"][value="notes"]')!);
    await click(button("Preview Copy to docs/wiki"));
    await click(button(/^Copy \d+ Files?$/));
    copied = true;
    t.calls.length = 0;
    // The copy certifies only the files it copied: the wiki is read again, and its missing standard files are set up.
    await emit(() => t.emitWikiApply({
      event: "done",
      data: { ...sampleWiki.applyDone, project_id: sampleProject.id, plan_id: copyPlan.plan_id, action: "copy", complete: true },
    }));
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply"]);
    expect(maps.runs).toHaveLength(0);
    expect(t.wikiPlanRequests.at(-1)?.input).toEqual({ action: "setup", selected: null, today: null });
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }));
    expect(maps.runs.map((run) => run.req.input.action)).toEqual(["refresh"]);
  });

  it("never shows a partial wiki setup as complete and leaves what is left to the wiki panel", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewNone);
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await click(button("Project Tools"));
    await emit(() => t.emitWikiApply({
      event: "done",
      data: applyDone(sampleProject.id, { complete: false, counts: { created: 2, kept: 1, failed: 1, pending: 1 } }),
    }));
    expect(status("wiki")).toBe("Needs attention");
    expect(detail("wiki")).toBe("Setup did not finish. Files already written stay. Review what is left in the wiki panel.");
    expect(titlebar()).toBe("!Needs attention");
    expect(button("Open the Wiki Panel")).toBeTruthy();
    expect(maps.runs).toHaveLength(0);
  });

  it("offers Try Again after a failed wiki setup, which reads and plans afresh", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewNone);
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await click(button("Project Tools"));
    await emit(() => t.emitWikiApply({ event: "failed", data: { code: "OAH_PLAN_STALE", message: "The plan is stale.", hint: null } }));
    expect(detail("wiki")).toBe("The project changed during setup. Nothing more was written.");
    expect(maps.runs).toHaveLength(0);
    t.calls.length = 0;
    await click(button("Try Again"));
    expect(document.activeElement?.classList.contains("project-prep")).toBe(true);
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply"]);
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }));
    expect(status("wiki")).toBe("Complete");
    expect(maps.runs).toHaveLength(1);
  });

  it("shows a map failure as needing attention and tries only the map again", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await click(button("Project Tools"));
    await emit(() => maps.runs[0]!.send({ event: "failed", data: { code: "OAH_IMPACT_RUNNER", message: "The runner failed.", hint: null } }));
    expect(status("impact-map")).toBe("Needs attention");
    expect(detail("impact-map")).toBe("The Impact Map run failed.");
    expect(step("impact-map").querySelector(".prep-step-error")?.textContent).toBe("OAH_IMPACT_RUNNER: The runner failed.");
    t.calls.length = 0;
    await click(button("Try Again"));
    expect(autoCalls(t)).toEqual(["start_impact_map"]);
    await emit(() => maps.done(1));
    expect(status("impact-map")).toBe("Complete");
    expect(titlebar()).toBe("✓Prepared");
  });

  it("is honest about a plain folder and an empty Git repository, and stays usable", async () => {
    const t = createFakeTransport();
    t.override.projectOpenDialog = async () => ({ ...sampleProject, kind: "folder" });
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(maps.runs).toHaveLength(0);
    expect(titlebar()).toBe("✓Wiki ready");
    await click(button("Project Tools"));
    expect(status("impact-map")).toBe("Not available");
    expect(detail("impact-map")).toBe("This folder is not a Git repository, so it has no Impact Map. The wiki works without one.");
    expect(button("Search the Wiki")).toBeTruthy();
    await unmount();

    const empty = createFakeTransport();
    empty.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    const held = heldMaps(empty);
    await openApp(empty);
    await click(projectButton());
    await emit(() => held.runs[0]!.send({
      event: "done",
      data: { project_id: sampleProject.id, action: "refresh", changed: false, graph: null, refusal: "OAH_IMPACT_NO_COMMIT" },
    }));
    await click(button("Project Tools"));
    expect(status("impact-map")).toBe("Not available");
    expect(detail("impact-map")).toBe("Make the first commit to build an Impact Map.");
    expect(titlebar()).toBe("✓Wiki ready");
    expect(button("Try Again")).toBeTruthy();
  });

  it("ties late results to the selection: a result for A after B is picked starts nothing", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = async ({ project_id }) =>
      project_id === sampleProject.id ? { ...sampleWiki.overviewNone, project_id } : { ...sampleWiki.overviewReady, project_id };
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(t.wikiApplyRequests.map((req) => req.project_id)).toEqual([sampleProject.id]);
    t.override.projectOpenDialog = async () => secondProject;
    await click(projectButton());
    expect(maps.runs.map((run) => run.req.project_id)).toEqual([secondProject.id]);
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }, 0));
    // A's late completion is not taken as this selection's, and A's map is never started.
    expect(maps.runs.map((run) => run.req.project_id)).toEqual([secondProject.id]);
    await emit(() => maps.done(0));
    expect(titlebar()).toBe("✓Prepared");
    // Back on A without a pick (a scan reread reports A): its superseded run shows as stopped, not as complete.
    t.override.projectCurrent = async () => sampleProject;
    await emit(() => t.emitScan({ scope: "root", keys: [] }));
    expect(titlebar()).toBe("○Stopped");
    await click(button("Project Tools"));
    expect(status("wiki")).toBe("Waiting");
    expect(detail("wiki")).toBe("Stopped when another project was opened.");
    expect(maps.runs.map((run) => run.req.project_id)).toEqual([secondProject.id]);
    expect(button("Prepare This Project")).toBeTruthy();
  });

  it("A → B → A: the new run of A waits for A's earlier task and never uses its result", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = async ({ project_id }) =>
      project_id === sampleProject.id ? { ...sampleWiki.overviewNone, project_id } : { ...sampleWiki.overviewReady, project_id };
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton()); // A: the apply stays in flight
    t.override.projectOpenDialog = async () => secondProject;
    await click(projectButton()); // B
    t.override.projectOpenDialog = async () => sampleProject;
    await click(projectButton()); // A again
    const overviewsOfA = () => t.calls.filter((call) => call === "project_wiki_overview").length;
    expect(overviewsOfA()).toBe(2); // A once, B once: the new A run waits
    await click(button("Project Tools"));
    expect(detail("wiki")).toBe("Waiting for this project's earlier step to finish…");
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }, 0));
    // The old result started no map for A; the new run read the wiki afresh and planned its own apply.
    expect(maps.runs.filter((run) => run.req.project_id === sampleProject.id)).toHaveLength(0);
    expect(overviewsOfA()).toBe(3);
    expect(t.wikiApplyRequests.map((req) => req.project_id)).toEqual([sampleProject.id, sampleProject.id]);
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }, 1));
    expect(maps.runs.filter((run) => run.req.project_id === sampleProject.id)).toHaveLength(1);
  });

  it("waits for a manual Graphify check and never takes its answer as the map preparation", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectToolsStatus = async ({ project_id }) => ({
      project_id,
      tools: sampleProjectTools.tools.map((card) => (card.id === "impact-map" ? { ...card, state: "ready" } : card)),
    });
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    const maps = heldMaps(t);
    await openApp(t);
    await click(button("Project Tools"));
    await click(button("Check Graphify"));
    expect(maps.runs.map((run) => run.req.input.action)).toEqual(["status"]);
    await click(button("Prepare This Project"));
    expect(detail("impact-map")).toBe("Waiting for the Impact Map run already in progress…");
    await emit(() => maps.done(0, false));
    expect(status("impact-map")).toBe("In progress");
    expect(maps.runs.map((run) => run.req.input.action)).toEqual(["status", "refresh"]);
    await emit(() => maps.done(1, true));
    expect(status("impact-map")).toBe("Complete");
  });

  it("calls a project without its own settings file one that uses the defaults on Project Tools only", async () => {
    const t = createFakeTransport({ project: { ...sampleProject, config: { state: "missing" } } });
    await openApp(t);
    await click(button("Project Tools"));
    expect(document.querySelector(".project-card [data-config]")?.textContent).toBe("Using OAH's default settings");
    await click(button("Team Workflow"));
    expect(document.querySelector(".project-card [data-config]")?.textContent).toBe("No OAH settings file yet");
  });

  it("shows the steps and the title bar status in Korean", async () => {
    const t = createFakeTransport();
    t.override.settingsGet = async () => ({ ...sampleSettings, ui: { theme: "dark", quick_start_dismissed: true, language: "ko" } });
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await emit(() => maps.done(0, false));
    expect(titlebar()).toBe("✓준비 완료");
    expect(document.querySelector(".prep-status")?.getAttribute("aria-label")).toBe("준비: 준비 완료");
    await click(document.querySelector<HTMLElement>(".prep-status")!);
    expect(document.getElementById("project-prep-title")?.textContent).toBe("프로젝트 준비");
    expect(status("wiki")).toBe("완료");
    expect(detail("impact-map")).toBe("영향 지도가 이미 최신이라 다시 만들지 않았습니다.");
    expect(document.querySelector(".project-tools-more summary")?.textContent).toBe("더 보기: 위키 패널, 설정, 로컬 인덱스, Graphify, Jev");
    expect(document.documentElement.dataset.theme).toBe("dark");
  });

  it("keeps Wiki Search one press away when prepared and returns focus to the step when the panel closes", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await emit(() => maps.done(0, false));
    await click(button("Project Tools"));
    await click(button("Search the Wiki"));
    expect(document.getElementById("project-wiki-query")).not.toBeNull();
    await click(button("Close"));
    expect(document.activeElement?.id).toBe("project-prep-wiki-action");
  });
});
