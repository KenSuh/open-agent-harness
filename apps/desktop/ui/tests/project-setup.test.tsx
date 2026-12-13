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

/** Cards of a Git project with no stored map yet; the shared sample's Impact Map card is for a plain folder. */
const noStoredMap = async ({ project_id }: WorkflowProjectReq) => ({
  project_id,
  tools: sampleProjectTools.tools.map((card) => (card.id === "impact-map" ? { ...card, state: "ready" } : card)),
});

/** Holds every Impact Map run so a test decides how and when each ends. A test that set no cards gets `noStoredMap`. */
function heldMaps(t: FakeTransport) {
  t.override.projectToolsStatus ??= noStoredMap;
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

/** A step on the preparation's one page: the setup result that the title bar status opens. */
function step(id: "wiki" | "impact-map"): HTMLElement {
  const found = document.querySelector<HTMLElement>(`.prep-ledger [data-step="${id}"]`);
  if (!found) throw new Error(`no step ${id}`);
  return found;
}
const status = (id: "wiki" | "impact-map") => step(id).querySelector(".seal")?.textContent;
const detail = (id: "wiki" | "impact-map") => step(id).querySelector(".what > p")?.textContent;
const titlebar = () => document.querySelector(".prep-status")?.textContent ?? null;
const pageTitle = () => document.querySelector("h1")?.textContent;

async function openApp(t: FakeTransport) {
  await mount(<App transport={t} />);
  return t;
}

/** Opens the preparation's page from the title bar status. */
async function openPreparation() {
  const status = document.querySelector<HTMLElement>(".prep-status");
  if (!status) throw new Error("no title bar preparation status");
  await click(status);
}

describe("Project preparation (standalone test transport)", () => {
  it("starts on an explicit folder pick: the wiki setup first, then one offline map refresh, and leads into first setup", async () => {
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
    // Opening a project with none open leads into its first setup; the title bar status opens the preparation result.
    expect(pageTitle()).toBe("First setup");
    await openPreparation();
    expect(document.querySelector('[data-setup-step="result"]')).not.toBeNull();
    expect(status("wiki")).toBe("Complete");
    expect(detail("wiki")).toBe("Added 4 missing standard files. Existing notes were not changed.");
    expect(status("impact-map")).toBe("Complete");
    expect(detail("impact-map")).toBe("The Impact Map was built for this checkout.");
    // Project Tools keeps the project's settings; the preparation is not repeated there.
    await click(button("Project Settings"));
    expect(pageTitle()).toBe("Project Settings");
    expect(document.querySelector(".project-prep")).toBeNull();
    // Nothing optional ran: no index, Graphify or Jev action (the result only reads Jev's status), and no second map run.
    expect(t.wikiIndexRequests).toEqual([]);
    expect(t.jevRequests.filter((request) => request.input.kind !== "status")).toEqual([]);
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
    await openPreparation();
    expect(detail("wiki")).toBe("The wiki has every standard file. Nothing was written.");
    expect(detail("impact-map")).toBe("The Impact Map was already current. Nothing was rebuilt.");
    expect(t.wikiPlanRequests).toEqual([]);
    expect(t.wikiApplyRequests).toEqual([]);
    expect(titlebar()).toBe("✓Prepared");
  });

  it("restores the saved project read-only: nothing is written or built on mount, page changes, Check Again, a scan reread or a cancelled picker", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectWikiOverview = overview(sampleWiki.overviewNone);
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    heldMaps(t);
    await openApp(t);
    await click(button("Project Settings"));
    await click(button("Check Again"));
    await emit(() => t.emitScan({ scope: "all", keys: [] }));
    await click(button("Team Workflow"));
    await click(button("Project Settings"));
    t.override.projectOpenDialog = async () => null;
    await click(projectButton());
    // The restore and the import only read the wiki; nothing of the preparation writes or builds.
    expect(autoCalls(t).filter((call) => call !== "project_wiki_overview")).toEqual([]);
    expect(titlebar()).toBe("○Not prepared yet");
    await openPreparation();
    expect(status("wiki")).toBe("Waiting");
    expect(detail("wiki")).toBe("This project has not been prepared yet. Nothing was written.");
    // An explicit Prepare is the other way to start it, and the first-project setup path is unchanged.
    const seen = autoCalls(t).length;
    await click(button("Prepare This Project"));
    expect(autoCalls(t).slice(seen)).toEqual(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply"]);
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
    await click(button("Project Settings"));
    await click(button("Settings"));
    await click(projectButton()); // the same project again while it runs
    // The restore at start read the wiki once; the pick then prepared it.
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply"]);
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }));
    await emit(() => maps.done(0));
    await emit(() => t.emitScan({ scope: "all", keys: [] }));
    await click(button("Project Settings"));
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply", "start_impact_map"]);
  });

  it("waits on an ambiguous wiki, lets the wiki panel resolve it, then goes on to the map once", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewChoose);
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(autoCalls(t)).toEqual(["project_wiki_overview"]);
    await openPreparation();
    expect(status("wiki")).toBe("Needs attention");
    expect(detail("wiki")).toBe("More than one folder looks like the wiki. Choose one in the wiki panel.");
    expect(status("impact-map")).toBe("Waiting");
    expect(detail("impact-map")).toBe("Waits until the wiki step is resolved.");
    expect(titlebar()).toBe("!Needs attention");
    await click(button("Open the Wiki Panel"));
    // The step leads to the Wiki page, whose own button opens the wiki panel.
    expect(document.querySelector("h1")?.textContent).toBe("Wiki");
    await click(document.getElementById("project-wiki-open")!);
    expect(document.activeElement?.classList.contains("wiki-panel")).toBe(true);
    await click(document.querySelector<HTMLInputElement>('input[name="project-wiki-folder"][value="wiki"]')!);
    await click(button("Preview Setup"));
    expect(t.wikiPlanRequests.map((req) => req.input)).toEqual([{ action: "setup", selected: "wiki", today: null }]);
    await click(button("Create 4 Files"));
    expect(maps.runs).toHaveLength(0);
    await emit(() => t.emitWikiApply({ event: "done", data: applyDone(sampleProject.id) }));
    expect(maps.runs.map((run) => run.req.input.action)).toEqual(["refresh"]);
    await emit(() => maps.done(0));
    // A second manual apply does not start the map again.
    await click(button("Back to the Wiki Overview"));
    expect(maps.runs).toHaveLength(1);
    await openPreparation();
    expect(status("wiki")).toBe("Complete");
    expect(status("impact-map")).toBe("Complete");
  });

  it("keeps the wiki panel, its result and focus through the scan that follows a manual recovery", async () => {
    // Core rereads the project after a wiki apply: the same project at a new revision must not close the panel.
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectWikiOverview = overview(sampleWiki.overviewChoose);
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await openPreparation();
    await click(button("Open the Wiki Panel"));
    await click(document.getElementById("project-wiki-open")!);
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
      await openPreparation();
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
      await openPreparation();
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
    await openPreparation();
    await click(button("Open the Wiki Panel"));
    await click(document.getElementById("project-wiki-open")!);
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
    await openPreparation();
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
    await openPreparation();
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
    await openPreparation();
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
    await openPreparation();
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
    await openPreparation();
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
    // Back on A without a pick (a scan reread reports A): what is on disk is read again, and A's superseded run is
    // never shown as complete. A has no wiki yet, so it is not prepared, and nothing is written.
    t.override.projectCurrent = async () => sampleProject;
    await emit(() => t.emitScan({ scope: "root", keys: [] }));
    expect(titlebar()).toBe("○Not prepared yet");
    await openPreparation();
    expect(status("wiki")).toBe("Waiting");
    expect(detail("wiki")).toBe("This project has not been prepared yet. Nothing was written.");
    expect(t.wikiApplyRequests.map((req) => req.project_id)).toEqual([sampleProject.id]);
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
    await openPreparation();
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
    await openPreparation();
    // The restore found a ready wiki and no map for this checkout; it built nothing.
    expect(detail("impact-map")).toBe("No Impact Map has been built for this checkout yet. Nothing was built.");
    // Graphify is checked from the Impact Map page; the preparation's page offers the build.
    await click(document.querySelector<HTMLElement>('.rail-item[data-page="impact"]')!);
    await click(button("Check Graphify"));
    expect(maps.runs.map((run) => run.req.input.action)).toEqual(["status"]);
    await openPreparation();
    await click(button("Build Impact Map"));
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
    await click(button("Project Settings"));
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
    await openPreparation();
    expect(status("wiki")).toBe("완료");
    expect(detail("impact-map")).toBe("영향 지도가 이미 최신이라 다시 만들지 않았습니다.");
    await click(document.querySelector<HTMLElement>('.rail-item[data-page="project-tools"]')!);
    // Project Tools names the project and keeps its settings; the preparation is not repeated there.
    expect(document.querySelector(".project-prep")).toBeNull();
    expect(document.getElementById("project-tools-title")?.textContent).toBe(`${sampleProject.root.split(/[\\/]/).filter(Boolean).at(-1)} 설정`);
    expect(document.querySelector("h1")?.textContent).toBe("프로젝트 설정");
    expect(document.documentElement.dataset.theme).toBe("dark");
  });

  it("leads from a prepared wiki step to the Wiki page, where search opens in one press and focus returns when it closes", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    await emit(() => maps.done(0, false));
    await openPreparation();
    await click(button("Search the Wiki"));
    expect(pageTitle()).toBe("Wiki");
    await click(document.getElementById("project-wiki-open")!);
    expect(document.getElementById("project-wiki-query")).not.toBeNull();
    await click(button("Close"));
    expect(document.activeElement?.id).toBe("project-wiki-open");
  });
});


describe("Prepared projects keep their readiness (standalone test transport)", () => {
  const STORED = { updated_at: "2026-12-01T08:00:00Z", files: 12 };
  /** Every tool card of a project, with the Impact Map card in `state`. */
  const toolsWithMap = (state: string) => async ({ project_id }: WorkflowProjectReq) => ({
    project_id,
    tools: sampleProjectTools.tools.map((card) => (card.id === "impact-map" ? { ...card, state } : card)),
  });
  const actions = (maps: ReturnType<typeof heldMaps>) => maps.runs.map((run) => `${run.req.project_id}:${run.req.input.action}`);
  /** Ends the n-th held map run as core does for a read-only status check of a map current for this checkout. */
  const current = (maps: ReturnType<typeof heldMaps>, index: number) => {
    const run = maps.runs[index]!;
    run.send({ event: "done", data: { project_id: run.req.project_id, action: run.req.input.action, changed: false, graph: "absent", refusal: null, map: STORED } });
  };

  it("A → B → A of prepared projects reads what is on disk each time and never writes or rebuilds", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    t.override.projectToolsStatus = toolsWithMap("map-found");
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton()); // A
    expect(titlebar()).toBe("…Preparing…");
    expect(actions(maps)).toEqual([`${sampleProject.id}:status`]);
    await emit(() => current(maps, 0));
    expect(titlebar()).toBe("✓Prepared");
    t.override.projectOpenDialog = async () => secondProject;
    await click(projectButton()); // B
    await emit(() => current(maps, 1));
    expect(titlebar()).toBe("✓Prepared");
    t.override.projectOpenDialog = async () => sampleProject;
    await click(projectButton()); // A again
    await emit(() => current(maps, 2));
    expect(titlebar()).toBe("✓Prepared");
    // Only read-only status checks ran: no plan, no write and no map build for either project.
    expect(actions(maps)).toEqual([`${sampleProject.id}:status`, `${secondProject.id}:status`, `${sampleProject.id}:status`]);
    expect(t.wikiPlanRequests).toEqual([]);
    expect(t.wikiApplyRequests).toEqual([]);
    await openPreparation();
    expect(detail("wiki")).toBe("The wiki has every standard file. Nothing was written.");
    expect(status("impact-map")).toBe("Complete");
    expect(detail("impact-map")).toBe("The stored Impact Map is current for this checkout. Nothing was rebuilt.");
    expect(document.querySelector('[data-step="impact-map"] [data-map-built]')?.textContent).toMatch(/^Last built .+ · 12 files\.$/);
  });

  it("restores the saved project's actual readiness at start with reads only, and shows it while it checks", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    t.override.projectToolsStatus = toolsWithMap("map-found");
    const maps = heldMaps(t);
    await openApp(t);
    expect(titlebar()).toBe("…Checking preparation…");
    expect(actions(maps)).toEqual([`${sampleProject.id}:status`]);
    await emit(() => current(maps, 0));
    expect(titlebar()).toBe("✓Prepared");
    expect(autoCalls(t)).toEqual(["project_wiki_overview", "start_impact_map"]);
    expect(t.wikiPlanRequests).toEqual([]);
    expect(t.wikiApplyRequests).toEqual([]);
  });

  it("tells a stale, missing, unavailable and different-project map apart and repairs each only on an explicit action", async () => {
    // Stale: a map is stored, but the status check does not find it current. A pick reports it and builds nothing.
    const stale = createFakeTransport();
    stale.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    stale.override.projectToolsStatus = toolsWithMap("map-found");
    const staleMaps = heldMaps(stale);
    await openApp(stale);
    await click(projectButton());
    await emit(() => staleMaps.done(0, false));
    await openPreparation();
    expect(status("impact-map")).toBe("Needs attention");
    expect(detail("impact-map")).toBe("An Impact Map is stored, but it is not current for this checkout. Nothing was rebuilt.");
    expect(actions(staleMaps)).toEqual([`${sampleProject.id}:status`]);
    await click(button("Refresh Impact Map"));
    expect(actions(staleMaps)).toEqual([`${sampleProject.id}:status`, `${sampleProject.id}:refresh`]);
    await emit(() => staleMaps.done(1, true));
    expect(detail("impact-map")).toBe("The Impact Map was built for this checkout.");
    await unmount();

    // Missing: the restore finds no stored map and starts no build; Build Impact Map does.
    const missing = createFakeTransport({ project: sampleProject });
    missing.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    missing.override.projectToolsStatus = toolsWithMap("ready");
    const missingMaps = heldMaps(missing);
    await openApp(missing);
    await openPreparation();
    expect(detail("impact-map")).toBe("No Impact Map has been built for this checkout yet. Nothing was built.");
    expect(missingMaps.runs).toHaveLength(0);
    await click(button("Build Impact Map"));
    expect(actions(missingMaps)).toEqual([`${sampleProject.id}:refresh`]);
    await unmount();

    // Unavailable: the runner cannot be used. The step says so and keeps Try Again.
    const unavailable = createFakeTransport({ project: sampleProject });
    unavailable.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    unavailable.override.projectToolsStatus = toolsWithMap("map-found");
    const unavailableMaps = heldMaps(unavailable);
    await openApp(unavailable);
    await emit(() => unavailableMaps.runs[0]!.send({ event: "failed", data: { code: "OAH_PROJECT_TOOLS_UNAVAILABLE", message: "The runner is not installed.", hint: null } }));
    await openPreparation();
    expect(status("impact-map")).toBe("Needs attention");
    expect(detail("impact-map")).toBe("The Impact Map run failed.");
    expect(button("Try Again")).toBeTruthy();
    await unmount();

    // Different project: a card answer for another project is not used.
    const other = createFakeTransport({ project: sampleProject });
    other.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    other.override.projectToolsStatus = async () => ({ ...sampleProjectTools, project_id: secondProject.id });
    const otherMaps = heldMaps(other);
    await openApp(other);
    await openPreparation();
    expect(status("impact-map")).toBe("Needs attention");
    expect(detail("impact-map")).toBe("The runner answered for a different project or action.");
    expect(otherMaps.runs).toHaveLength(0);
  });

  it.each(["unknown", "absent from the answer"])("a pick with an Impact Map card %s and no fresh facts builds only on an explicit action", async (state) => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    t.override.projectToolsStatus = state === "unknown"
      ? toolsWithMap("unknown")
      : async ({ project_id }) => ({ project_id, tools: sampleProjectTools.tools.filter((card) => card.id !== "impact-map") });
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(actions(maps)).toEqual([`${sampleProject.id}:status`]);
    await emit(() => maps.done(0, false));
    expect(actions(maps)).toEqual([`${sampleProject.id}:status`]);
    await openPreparation();
    expect(status("impact-map")).toBe("Needs attention");
    expect(detail("impact-map")).toBe("OAH could not confirm that the stored Impact Map is current. Nothing was rebuilt.");
    await click(button("Refresh Impact Map"));
    expect(actions(maps)).toEqual([`${sampleProject.id}:status`, `${sampleProject.id}:refresh`]);
  });

  it("a pick with a card that confirms no map is stored makes the first build", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    t.override.projectToolsStatus = toolsWithMap("ready");
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(actions(maps)).toEqual([`${sampleProject.id}:refresh`]);
  });

  it("a pick with a card that says there is no commit reports it and builds nothing", async () => {
    const t = createFakeTransport();
    t.override.projectWikiOverview = overview(sampleWiki.overviewReady);
    t.override.projectToolsStatus = toolsWithMap("no-commit");
    const maps = heldMaps(t);
    await openApp(t);
    await click(projectButton());
    expect(maps.runs).toHaveLength(0);
    await openPreparation();
    expect(status("impact-map")).toBe("Not available");
  });

  it("keeps a missing wiki of a restored project apart from an incomplete one, writing neither", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectWikiOverview = async ({ project_id }) => ({
      ...sampleWiki.overviewReady,
      project_id,
      target: { state: "incomplete", dir: "docs/wiki", creates: 2, sets_dir: false, error: null },
    });
    heldMaps(t);
    await openApp(t);
    await openPreparation();
    expect(status("wiki")).toBe("Needs attention");
    expect(detail("wiki")).toBe("Some standard wiki files are missing. Nothing was written. Prepare This Project adds them.");
    expect(t.wikiPlanRequests).toEqual([]);
    const seen = autoCalls(t).length;
    t.override.projectWikiPlan = async ({ project_id }) => planWithoutUpgrade(project_id);
    await click(document.getElementById("project-prep-wiki-action")!);
    expect(autoCalls(t).slice(seen)).toEqual(["project_wiki_overview", "project_wiki_plan", "start_project_wiki_apply"]);
  });
});
