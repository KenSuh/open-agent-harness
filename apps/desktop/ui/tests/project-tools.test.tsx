// 한국어: 프로젝트 도구 카드 테스트 — core 공유 샘플로 카드 순서·글 상태·다음 단계를 보고, 프로젝트가 바뀐 뒤 늦게 온 응답을 버리며, 다시 확인이 한 번만 알림을 낸다 (독립 테스트 전송 계층).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ImpactMapAction, ImpactMapRunDto, ProjectToolsDto, TaskEvent } from "../src/contract";
import { button, click, emit, mount, projectButton, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleProject, sampleProjectTools } from "./support/fakeTransport";
import { syntheticTools } from "./support/synthetic";

afterEach(async () => {
  await unmount();
});

async function openPage(t = createFakeTransport({ project: sampleProject })) {
  await mount(<App transport={t} />);
  await click(button("Project Settings"));
  return t;
}

function tool(id: string): HTMLElement {
  const found = document.querySelector<HTMLElement>(`[data-tool="${id}"]`);
  if (!found) throw new Error(`no card for ${id}`);
  return found;
}

const toolIds = () => Array.from(document.querySelectorAll("[data-tool]")).map((node) => node.getAttribute("data-tool"));
const announced = () => document.querySelector('.project-tools [role="status"]')?.textContent ?? "";
const secondProject = { ...sampleProject, id: "second-project", root: "/example/second" };
const forProject = (id: string, status: string): ProjectToolsDto => ({
  project_id: id,
  tools: sampleProjectTools.tools.map((card) => (card.id === "wiki" ? { ...card, status } : card)),
});

function withBuildableMap() {
  const t = createFakeTransport({ project: sampleProject });
  t.override.projectToolsStatus = async ({ project_id }) => ({
    project_id,
    tools: sampleProjectTools.tools.map((card) =>
      card.id === "impact-map" ? { ...card, state: "ready" } : card
    ),
  });
  return t;
}

describe("Project tool cards (standalone test transport)", () => {
  it("starts an Impact Map job only on request and uses the returned task id to cancel it", async () => {
    const t = withBuildableMap();
    let deliver: (event: TaskEvent<ImpactMapRunDto>) => void = () => {
      throw new Error("No Impact Map request was started");
    };
    t.override.startImpactMap = async (req, onEvent) => {
      expect(req).toEqual({ project_id: sampleProject.id, input: { action: "refresh" } });
      deliver = onEvent;
      return "impact-1";
    };
    await openPage(t);
    expect(t.calls).not.toContain("start_impact_map");
    await click(button("Build Impact Map"));
    await emit(() => deliver({ event: "progress", data: { phase: "building-impact-map", done: 1, total: 2 } }));
    expect(tool("impact-map").querySelector('[role="status"]')?.textContent).toContain("Building the map locally");
    await click(button("Cancel"));
    expect(t.calls).toContain("task_cancel:impact-1");
    await emit(() => deliver({ event: "cancelled" }));
    expect(tool("impact-map").querySelector('[role="status"]')?.textContent).toContain("The run stopped");
    expect(button("Build Impact Map").getAttribute("aria-disabled")).toBe("false");
  });

  it("ignores an Impact Map completion for a previously selected project", async () => {
    const t = withBuildableMap();
    let deliver: (event: TaskEvent<ImpactMapRunDto>) => void = () => {
      throw new Error("No Impact Map request was started");
    };
    t.override.startImpactMap = async (_req, onEvent) => {
      deliver = onEvent;
      return "impact-1";
    };
    t.override.projectOpenDialog = async () => secondProject;
    await openPage(t);
    await click(button("Build Impact Map"));
    await click(projectButton());
    await emit(() => deliver({
      event: "done",
      data: { project_id: sampleProject.id, action: "refresh", changed: true, graph: "available", refusal: null },
    }));
    expect(tool("impact-map").textContent).not.toContain("Impact Map built.");
    expect(tool("impact-map").textContent).not.toContain("The Graphify file matches this checkout");
    expect(button("Build Impact Map").getAttribute("aria-disabled")).toBe("false");
  });

  it("is not read without a project", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    await click(button("Project Settings"));
    expect(t.calls).not.toContain("project_tools_status");
    expect(document.querySelector(".project-tools")).toBeNull();
  });

  it("shows the three cards as name, text status, then next step, on their own page apart from the workflow controls", async () => {
    const t = await openPage();
    expect(toolIds()).toEqual(["wiki", "impact-map", "jev"]);
    for (const card of sampleProjectTools.tools.filter((card) => card.id !== "jev")) {
      const node = tool(card.id);
      // The Wiki and Impact Map cards are laid out for a page of their own: the work, then the files and notes beside it.
      expect(Array.from(node.children).map((child) => child.className)).toEqual(["tool-card-main", "tool-card-side"]);
      const main = node.querySelector<HTMLElement>(":scope > .tool-card-main")!;
      const parts = Array.from(main.children).map((child) => child.className || child.tagName);
      // On the Wiki page the summary above the card holds the next step and the open button.
      expect(parts.slice(0, card.id === "wiki" ? 2 : 3)).toEqual(card.id === "wiki" ? ["H3", "tool-status"] : ["H3", "tool-status", "tool-next"]);
      expect(node.querySelector("h3")?.textContent).toBe(card.name);
      expect(node.querySelector(".tool-status")?.textContent).toBe(card.status);
      expect(node.querySelector(".tool-next")?.textContent ?? null).toBe(card.id === "wiki" ? null : `Next step: ${card.next_step}`);
      expect(node.getAttribute("data-state")).toBe(card.state);
      expect(node.getAttribute("aria-labelledby")).toBe(node.querySelector("h3")?.id);
      const controls = Array.from(node.querySelectorAll("button, a, input, select, textarea"));
      expect(controls.map((control) => control.textContent)).toEqual(
        [
          `Edit ${card.name} Settings`,
          ...(card.id === "wiki" ? ["Local Wiki Index"] : []),
        ],
      );
    }
    // Jev is laid out as settings rows: this project's own setting with its state and one action, then this device's
    // approvals with theirs. A healthy setting is said once, by its chip. Core's full status, files and notes wait under
    // Details; core's next step names a control by its old name, so the rows' own actions stand for it.
    const jevCard = sampleProjectTools.tools.find((card) => card.id === "jev")!;
    const jev = tool("jev");
    expect(jev.getAttribute("data-layout")).toBe("settings");
    expect(Array.from(jev.children).map((child) => child.className || child.tagName)).toEqual(["H3", "settings-row", "settings-row jev-approvals", "tool-more"]);
    expect(jev.querySelector("h3")?.textContent).toBe(jevCard.name);
    expect(jev.getAttribute("data-state")).toBe(jevCard.state);
    expect(jev.getAttribute("aria-labelledby")).toBe(jev.querySelector("h3")?.id);
    expect(jev.querySelector('[data-row="config"] .settings-row-label')?.textContent).toBe("This project's settings On");
    expect(jev.querySelector('[data-row="config"] .tool-status')).toBeNull();
    expect(jev.querySelector('[data-row="approvals"] .settings-row-label')?.textContent).toBe("Approvals on this device 0 of 4 approved");
    const jevMore = jev.querySelector<HTMLDetailsElement>('details[data-more="jev"]')!;
    expect(jevMore.open).toBe(false);
    expect(jevMore.querySelector(".tool-status-full")?.textContent).toBe(jevCard.status);
    expect(jevMore.querySelector(".tool-next")).toBeNull();
    expect(Array.from(jev.querySelectorAll("button, a, input, select, textarea")).map((control) => control.textContent)).toEqual(
      ["Edit Jev Settings", "Manage Jev API key in Settings", "Review Jev Approvals"],
    );
    expect(tool("wiki").querySelector("code")?.textContent).toBe("docs/wiki");
    expect(tool("wiki").querySelector(".tool-paths")?.textContent).toContain("(in the project)");
    expect(tool("jev").querySelector(".tool-notes")?.textContent).toContain("did not look for a key");
    expect(t.calls.filter((call) => call === "project_tools_status")).toHaveLength(1);
    expect(announced()).toBe("");
    // The tools have their own page. The workflow controls stay on Team Workflow, which reads no tool status.
    expect(document.querySelector("h1")?.textContent).toBe("Project Settings");
    expect(document.querySelectorAll("[data-section]")).toHaveLength(0);
    await click(button("Team Workflow"));
    expect(toolIds()).toEqual([]);
    expect(document.querySelectorAll("[data-section]").length).toBeGreaterThan(0);
    expect(document.querySelector('[aria-label="Workflow status"]')).not.toBeNull();
    expect(document.querySelector('[aria-label="Rules"]')).not.toBeNull();
    expect(document.querySelector('[aria-label="Assignment shortcuts"]')).not.toBeNull();
    expect(t.calls.filter((call) => call === "project_tools_status")).toHaveLength(1);
  });

  it("shows the reason between the status and the next step, in the row of a setting that cannot run", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectToolsStatus = async ({ project_id }) => ({
      project_id,
      tools: sampleProjectTools.tools.map((card) =>
        card.id === "jev" ? { ...card, state: "invalid", reason: "enabled under [rerank] is not true or false." } : card,
      ),
    });
    await openPage(t);
    const row = tool("jev").querySelector('[data-row="config"] .settings-row-text')!;
    expect(Array.from(row.children).map((child) => child.className)).toEqual(["settings-row-label", "tool-status", "tool-reason", "tool-next"]);
    expect(row.querySelector(".status-chip")?.textContent).toBe("Needs attention");
    expect(tool("jev").querySelector(".tool-reason")?.textContent).toMatch(/not true or false/);
    // The fix is in the row, not one press away.
    expect(row.querySelector(".tool-next")?.textContent).toMatch(/^Next step: /);
    expect(tool("jev").querySelector('details[data-more="jev"] .tool-next')).toBeNull();
  });

  it("drops the previous project's answer when it arrives after the swap", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const late = deferred<ProjectToolsDto>();
    t.override.projectOpenDialog = async () => secondProject;
    t.override.projectToolsStatus = async ({ project_id }) =>
      project_id === sampleProject.id ? late.promise : forProject(project_id, "Second project wiki.");
    await openPage(t);
    expect(toolIds()).toEqual([]);
    await click(projectButton());
    expect(tool("wiki").querySelector(".tool-status")?.textContent).toBe("Second project wiki.");
    await emit(() => late.resolve(forProject(sampleProject.id, "First project wiki.")));
    expect(tool("wiki").querySelector(".tool-status")?.textContent).toBe("Second project wiki.");
    expect(document.querySelector(".project-tools [role='alert']")).toBeNull();
  });

  it("never shows an answer that names another project", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectToolsStatus = async () => forProject("some-other-project", "Another project's wiki.");
    await openPage(t);
    expect(toolIds()).toEqual([]);
    expect(document.body.textContent).not.toContain("Another project's wiki.");
    expect(document.querySelector(".project-tools [role='alert']")?.textContent).toMatch(/another project/);
  });

  it("Check Again reads once more, keeps focus, ignores a second press while busy and announces once", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await openPage(t);
    const again = deferred<ProjectToolsDto>();
    t.override.projectToolsStatus = () => again.promise;
    const check = button("Check Again");
    expect(check.getAttribute("aria-disabled")).toBe("false");
    check.focus();
    await click(check);
    expect(check.getAttribute("aria-disabled")).toBe("true");
    expect(check.disabled).toBe(false);
    expect(document.activeElement).toBe(check);
    expect(document.querySelector(".tool-cards")?.getAttribute("aria-busy")).toBe("true");
    await click(check);
    expect(t.calls.filter((call) => call === "project_tools_status")).toHaveLength(2);
    expect(announced()).toBe("");

    await emit(() => again.resolve(forProject(sampleProject.id, "No wiki folder found in this project.")));
    expect(tool("wiki").querySelector(".tool-status")?.textContent).toBe("No wiki folder found in this project.");
    // One announcement for the check: the rows' own status lines did not read or announce again.
    expect(Array.from(document.querySelectorAll('.project-tools [role="status"]')).filter((node) => node.textContent?.startsWith("Checked again"))).toHaveLength(1);
    expect(announced()).toMatch(/^Checked again\. Project Wiki: No wiki folder found in this project\. Impact Map: /);
    expect(document.activeElement).toBe(check);
    expect(check.getAttribute("aria-disabled")).toBe("false");
  });

  it("a failed check says why beside Check Again, leaves the workflow usable and recovers", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectToolsStatus = async () => {
      throw { code: "OAH_PROJECT_CHANGED", message: "the open project changed", hint: "Open the project again." };
    };
    await openPage(t);
    const alert = document.querySelector(".project-tools [role='alert']");
    expect(alert?.textContent).toContain("OAH_PROJECT_CHANGED: the open project changed");
    expect(alert?.textContent).toContain("Open the project again.");
    expect(toolIds()).toEqual([]);
    // A failed tools check does not take Team Workflow down with it.
    await click(button("Team Workflow"));
    expect(document.querySelectorAll("[data-section]").length).toBeGreaterThan(0);
    expect(document.body.textContent).not.toContain("OAH_PROJECT_CHANGED");
    await click(button("Project Settings"));
    expect(document.querySelector(".project-tools [role='alert']")?.textContent).toContain("OAH_PROJECT_CHANGED");

    t.override.projectToolsStatus = undefined;
    await click(button("Check Again"));
    expect(document.querySelector(".project-tools [role='alert']")).toBeNull();
    expect(toolIds()).toEqual(["wiki", "impact-map", "jev"]);
  });
});

/** The Impact Map card in core's own words (no map built yet, or a map file found), with runs the test answers. */
function withMap(kind: keyof typeof syntheticTools) {
  const t = createFakeTransport({ project: sampleProject });
  t.override.projectToolsStatus = async ({ project_id }) => ({ ...syntheticTools[kind], project_id });
  const runs: { projectId: string; action: ImpactMapAction; deliver: (event: TaskEvent<ImpactMapRunDto>) => void }[] = [];
  t.override.startImpactMap = async (req, onEvent) => {
    runs.push({ projectId: req.project_id, action: req.input.action, deliver: onEvent });
    return "impact-" + runs.length;
  };
  const newest = () => {
    const run = runs[runs.length - 1];
    if (!run) throw new Error("No Impact Map request was started");
    return run;
  };
  /** Ends a run the way core does: with an answer for the project and action that asked. */
  const answer = (change: Partial<ImpactMapRunDto> = {}, run = newest()) =>
    emit(() => run.deliver({
      event: "done",
      data: { project_id: run.projectId, action: run.action, changed: false, graph: "absent", refusal: null, ...change },
    }));
  return { t, runs, newest, answer };
}

const coreCard = (kind: keyof typeof syntheticTools) => syntheticTools[kind].tools.find((card) => card.id === "impact-map")!;
const mapStatus = () => tool("impact-map").querySelector<HTMLElement>(".tool-status")!;
const mapNext = () => tool("impact-map").querySelector<HTMLElement>(".tool-next");
const mapProgress = () => tool("impact-map").querySelector('[role="status"]')?.textContent ?? "";
const mapAlert = () => tool("impact-map").querySelector('[role="alert"]')?.textContent ?? null;
const checked = () => mapStatus().hasAttribute("data-checked");
const graphResult = () => tool("impact-map").querySelector<HTMLElement>(".tool-optional [data-graph]");

describe("what the Impact Map card says about the map", () => {
  it("calls the map checked only after a Refresh really answered, and says what a newer read found on Check Again", async () => {
    const { t, answer } = withMap("mapFound");
    const core = coreCard("mapFound");
    await openPage(t);
    // Reading the card checks nothing, so the card claims nothing: it is core's own cautious sentence.
    expect(checked()).toBe(false);
    expect(mapStatus().textContent).toBe(core.status);
    expect(mapNext()?.textContent).toBe("Next step: " + core.next_step);
    expect(t.calls).not.toContain("start_impact_map");

    await click(button("Refresh Impact Map"));
    // A run in progress is not an answer yet.
    expect(checked()).toBe(false);
    expect(mapProgress()).toBe("Preparing to build the map…");

    await answer({ changed: false });
    expect(checked()).toBe(true);
    expect(mapStatus().textContent).toMatch(/^The Impact Map was checked at .+\. It was already current for this checkout\.$/);
    // The earlier read's advice to refresh no longer applies, so it is not left standing beside the result.
    expect(mapNext()?.hasAttribute("data-after-run")).toBe(true);
    expect(mapNext()?.textContent).toBe("Nothing more is needed now. Refresh the map again after this checkout changes.");
    expect(tool("impact-map").textContent).not.toContain(core.next_step);

    // Check Again is a newer read. It checks nothing about the map, and the card says exactly that again.
    await click(button("Check Again"));
    expect(checked()).toBe(false);
    expect(mapStatus().textContent).toBe(core.status);
    expect(mapNext()?.hasAttribute("data-after-run")).toBe(false);
    expect(mapNext()?.textContent).toBe("Next step: " + core.next_step);
    expect(announced()).toContain("Impact Map: " + core.status);
  });

  it("keeps a build's result but lets a newer Graphify check without map facts decide the page's chip", async () => {
    const { t, answer } = withMap("mapFound");
    await openPage(t);
    await click(document.querySelector<HTMLElement>('.rail-item[data-page="impact"]')!);
    const chip = () => document.querySelector('[data-summary="impact-map"] [data-chip]')?.textContent;
    expect(chip()).toBe("Not checked");
    await click(button("Refresh Impact Map"));
    expect(chip()).toBe("Working…");
    await answer({ changed: true, map: { updated_at: "2026-12-11T09:00:00Z", files: 12 } });
    expect(chip()).toBe("Current");
    const built = mapStatus().textContent;
    expect(built).toMatch(/^The Impact Map was built for this checkout/);
    // The checkout changed after the build; the Graphify check's status answer carries no map facts, as core does for a
    // map that is no longer current.
    await click(button("Check Graphify"));
    await answer({ map: null });
    expect(chip()).toBe("Not checked");
    expect(document.querySelector('[data-summary="impact-map"] [data-chip]')?.getAttribute("data-tone")).toBe("idle");
    // The build's own result is history and stays on the card; only the facts of the newer answer, which has none, are gone.
    expect(mapStatus().textContent).toMatch(/^The Impact Map was built for this checkout at .+\.$/);
    expect(mapStatus().textContent).not.toContain("Last built");
    // A newer answer with the verified map's facts makes it current again.
    await click(button("Check Graphify"));
    await answer({ map: { updated_at: "2026-12-11T09:00:00Z", files: 12 } });
    expect(chip()).toBe("Current");
  });

  it("says a new map was built when the run changed it", async () => {
    const { t, answer } = withMap("mapFound");
    await openPage(t);
    await click(button("Refresh Impact Map"));
    await answer({ changed: true });
    expect(mapStatus().textContent).toMatch(/^The Impact Map was built for this checkout at .+\.$/);
    expect(mapProgress()).toBe("Impact Map built.");
  });

  it("stops calling the map checked once a newer Refresh runs, and after one that failed, was refused or was stopped", async () => {
    const { t, newest, answer } = withMap("mapFound");
    await openPage(t);
    await click(button("Refresh Impact Map"));
    await answer({ changed: true });
    expect(checked()).toBe(true);

    // A newer run is in progress: what the earlier one found is no longer the newest thing known.
    await click(button("Refresh Impact Map"));
    expect(checked()).toBe(false);
    expect(tool("impact-map").textContent).not.toContain("Nothing more is needed now.");
    // A failure as core would report it (a fixture message).
    await emit(() => newest().deliver({ event: "failed", data: { code: "OAH_IMPACT_GIT_FAILED", message: "Git could not read the repository.", hint: null } }));
    expect(mapAlert()).toBe("Git could not read the repository. OAH_IMPACT_GIT_FAILED");
    expect(checked()).toBe(false);
    expect(tool("impact-map").textContent).not.toContain("Nothing more is needed now.");

    await click(button("Refresh Impact Map"));
    await answer({ refusal: "OAH_IMPACT_NO_COMMIT" });
    expect(mapAlert()).toBe("Make the first commit to build an Impact Map. OAH_IMPACT_NO_COMMIT");
    expect(checked()).toBe(false);

    await click(button("Refresh Impact Map"));
    await click(button("Cancel"));
    await emit(() => newest().deliver({ event: "cancelled" }));
    expect(mapProgress()).toBe("The run stopped. OAH is checking the current map.");
    expect(checked()).toBe(false);
  });
});

describe("the optional Graphify check on the Impact Map card", () => {
  it("is offered without a map, and a missing Graphify file is no problem with the map", async () => {
    const { t, runs, answer } = withMap("noMap");
    await openPage(t);
    const optional = () => tool("impact-map").querySelector<HTMLElement>(".tool-optional")!;
    expect(optional().querySelector("h4")?.textContent).toBe("Graphify graph (optional)");
    expect(optional().textContent).toContain("The Impact Map is built and refreshed without one.");
    expect(graphResult()).toBeNull();

    await click(button("Check Graphify"));
    // It is a read-only check of its own, not a build.
    expect(runs.map((run) => run.action)).toEqual(["status"]);
    await answer({ graph: "absent" });
    expect(graphResult()?.getAttribute("data-graph")).toBe("absent");
    expect(graphResult()?.textContent).toBe("No Graphify file was found at the configured path. The Impact Map does not need one.");
    expect(mapAlert()).toBeNull();
    expect(tool("impact-map").getAttribute("data-state")).toBe("ready");
    expect(mapStatus().textContent).toBe(coreCard("noMap").status);
    expect(checked()).toBe(false);
    expect(button("Build Impact Map").getAttribute("aria-disabled")).toBe("false");
  });

  it("does not stand in for a map check, and what a Refresh found stays when the graph turns out to be out of date", async () => {
    const { t, answer } = withMap("mapFound");
    await openPage(t);
    // A graph that matches says nothing about whether the map is current.
    await click(button("Check Graphify"));
    await answer({ graph: "available" });
    expect(graphResult()?.textContent).toBe("The Graphify file matches this checkout.");
    expect(checked()).toBe(false);
    expect(mapStatus().textContent).toBe(coreCard("mapFound").status);

    await click(button("Refresh Impact Map"));
    await answer({ changed: true, graph: "available" });
    expect(checked()).toBe(true);
    await click(button("Check Graphify"));
    expect(checked()).toBe(true);
    await answer({ graph: "stale" });
    expect(graphResult()?.getAttribute("data-graph")).toBe("stale");
    expect(graphResult()?.textContent).toBe("The Graphify file is from a different branch or commit.");
    expect(checked()).toBe(true);
    expect(mapStatus().textContent).toMatch(/^The Impact Map was built for this checkout at /);
  });
});

describe("Impact Map runs of several projects", () => {
  it("keeps a run and its result with the project that asked, and says so while another project is open", async () => {
    const { t, runs, answer } = withMap("mapFound");
    const next = [secondProject, sampleProject];
    t.override.projectOpenDialog = async () => next.shift()!;
    await openPage(t);
    const first = document.querySelector(".titlebar .project-name")?.textContent;
    const notice = () => document.querySelector<HTMLElement>("[data-other-project-tasks]");
    expect(notice()).toBeNull();
    await click(button("Refresh Impact Map"));
    expect(mapProgress()).toBe("Preparing to build the map…");
    expect(notice()).toBeNull();

    // The second project is opened while the first one's run is still going.
    await click(projectButton());
    expect(document.querySelector(".titlebar .project-name")?.textContent).not.toBe(first);
    expect(notice()?.textContent).toBe(
      "An Impact Map run is still in progress in another project: " + first +
        ". Its progress and result are shown when that project is the current one.",
    );
    expect(mapProgress()).toBe("");
    expect(checked()).toBe(false);
    expect(button("Refresh Impact Map").getAttribute("aria-disabled")).toBe("false");
    expect(document.querySelector("button[aria-disabled] ~ button")?.textContent).not.toBe("Cancel");

    // The first project's run ends while the second is on screen: nothing of it appears here.
    await answer({ changed: true }, runs[0]);
    expect(notice()).toBeNull();
    expect(checked()).toBe(false);
    expect(mapProgress()).toBe("");
    expect(mapStatus().textContent).toBe(coreCard("mapFound").status);

    // Back in the first project, its own result is there.
    await click(projectButton());
    expect(document.querySelector(".titlebar .project-name")?.textContent).toBe(first);
    expect(checked()).toBe(true);
    expect(mapStatus().textContent).toMatch(/^The Impact Map was built for this checkout at /);
    expect(mapProgress()).toBe("Impact Map built.");
    expect(runs).toHaveLength(1);
  });
});
