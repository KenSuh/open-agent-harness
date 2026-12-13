// 한국어: 홈·최근 프로젝트·프로젝트 활동(작업 중·검증·자동 진행)·Jev 자동 사용 화면 테스트 — 가짜 전송 계층만 쓴다.
import { afterEach, describe, expect, it } from "vitest";
import { App, type Page } from "../src/App";
import type { ActivityImpactDto, ActivitySnapshotDto, GateRow, ProjectActivityReq, SessionRow } from "../src/projectActivity";
import type { ProjectDto } from "../src/contract";
import { button, click, emit, flush, mount, press, projectButton, settingsTab, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleProject, type FakeTransport } from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

const other: ProjectDto = { ...sampleProject, id: "project-other", root: "/example/other-tree" };

function session(id: string, over: Partial<SessionRow> = {}): SessionRow {
  return {
    id, task: "task-" + id, agent: "codex", worktree: "/example/worktrees/" + id, branch: "feature/" + id,
    created_at: "2026-12-11T09:00:00Z", expires_at: "2026-12-11T13:00:00Z", state: "active",
    scope: ["src/" + id + ".ts"], overlaps: [], worktree_available: true, ...over,
  };
}

function gate(id: string, over: Partial<GateRow> = {}): GateRow {
  return { id, title: "Gate " + id, ledger: "reports/GATES.md", session_id: null, state: "pending", evidence: null, ...over };
}

function snapshot(projectId: string, over: Partial<ActivitySnapshotDto> = {}): ActivitySnapshotDto {
  return {
    kind: "snapshot", project_id: projectId, state: "ready", reason: null, truncated: false,
    sessions: [session("s1", { overlaps: ["s2"] }), session("s2", { state: "expired", agent: "claude" })],
    gates: [
      gate("G1", { state: "passed", session_id: "s1", evidence: "vitest 12/12" }),
      gate("G2", { state: "failed" }),
      gate("G3", { state: "running", session_id: "s1" }),
      gate("G4", { state: "landing", session_id: "s2" }),
    ],
    ...over,
  };
}

function impact(req: ProjectActivityReq, over: Partial<ActivityImpactDto> = {}): ActivityImpactDto {
  const input = req.input as { session_id: string; secondary: boolean };
  return {
    kind: "impact", project_id: req.project_id, session_id: input.session_id, state: "ready", reason: null,
    checkout: "0123456789abcdef0123", changed: ["src/" + input.session_id + ".ts"],
    first: [{ from: "src/" + input.session_id + ".ts", to: "src/near.ts", binding: "pin" }],
    second: input.secondary ? [{ from: "src/near.ts", to: "src/far.ts", binding: "mention" }] : [],
    truncated: false, ...over,
  };
}

function withActivity(t: FakeTransport, snap: (projectId: string) => ActivitySnapshotDto = snapshot) {
  t.override.projectActivity = async (req) => (req.input.kind === "snapshot" ? snap(req.project_id) : impact(req));
  return t;
}

const kinds = (t: FakeTransport) => t.activityRequests.map((req) => (req.input.kind === "snapshot" ? "snapshot" : "impact:" + req.input.session_id + (req.input.secondary ? "+2" : "")));
const tabs = () => Array.from(document.querySelectorAll<HTMLButtonElement>('[role="tab"][data-session]'));
const selected = () => tabs().find((tab) => tab.getAttribute("aria-selected") === "true")?.getAttribute("data-session");
const rail = async (page: Page) => click(document.querySelector<HTMLElement>(`.rail-item[data-page="${page}"]`)!);
const title = () => document.querySelector("h1")?.textContent;

describe("Home", () => {
  it("leads with Continue for the last remembered project and reopens it by ID alone, as an explicit pick", async () => {
    const t = createFakeTransport();
    t.recent = [{ id: "rec-app", root: sampleProject.root }, { id: "rec-other", root: other.root }];
    t.recentProjects = { "rec-app": sampleProject };
    await mount(<App transport={t} />);
    expect(title()).toBe("Home");
    const go = document.querySelector<HTMLButtonElement>("[data-home-continue]")!;
    expect(go.textContent).toBe("Continue This Project");
    expect(document.querySelector("[data-continue]")?.textContent).toContain("app");
    expect(document.querySelector("[data-home-open]")?.textContent).toBe("Open Project…");
    expect(Array.from(document.querySelectorAll("[data-recent]")).map((row) => row.getAttribute("data-recent"))).toEqual(["rec-app", "rec-other"]);
    // Nothing of the project is read before the person chooses.
    expect(t.calls).not.toContain("project_wiki_overview");
    await click(go);
    expect(t.openRecentRequests).toEqual([{ id: "rec-app" }]);
    expect(t.calls).not.toContain("project_open_dialog");
    expect(document.querySelector(".project-name")?.textContent).toBe("app");
    // Reopening counts as picking the folder, so the usual preparation starts.
    expect(t.calls).toContain("project_wiki_overview");
    // Continuing goes on to the project's Next Step.
    expect(title()).toBe("Next Step");
    expect(document.querySelector("[data-home-next]")).not.toBeNull();
    // Back on Start, the list is read again for the new project and leaves the open one out.
    await rail("home");
    expect(t.calls.filter((call) => call === "project_recent").length).toBeGreaterThanOrEqual(2);
    expect(Array.from(document.querySelectorAll("[data-recent]")).map((row) => row.getAttribute("data-recent"))).toEqual(["rec-other"]);
  });

  it("opens a picked folder from Start into first setup, and keeps the remembered list folded until asked", async () => {
    const t = createFakeTransport();
    t.recent = [{ id: "rec-other", root: other.root }];
    t.override.projectOpenDialog = async () => sampleProject;
    await mount(<App transport={t} />);
    const fold = document.querySelector<HTMLDetailsElement>("#home-recent")!;
    expect(fold.open).toBe(false);
    await click(document.querySelector<HTMLButtonElement>("[data-home-recent]")!);
    expect(fold.open).toBe(true);
    await click(document.querySelector<HTMLButtonElement>("[data-home-open]")!);
    expect(t.calls.filter((call) => call === "project_open_dialog")).toHaveLength(1);
    expect(title()).toBe("First setup");
    expect(document.querySelector('[data-setup-step="agents"]')).not.toBeNull();
  });

  it("keeps the current project and says why when a remembered project cannot be reopened", async () => {
    const t = createFakeTransport();
    t.recent = [{ id: "gone", root: "/example/gone" }];
    await mount(<App transport={t} />);
    await click(document.querySelector<HTMLButtonElement>("[data-home-continue]")!);
    expect(t.openRecentRequests).toEqual([{ id: "gone" }]);
    expect(document.querySelector(".project-name")?.textContent).toBe("No project open");
    expect(document.body.textContent).toContain("OAH_PROJECT_NOT_REMEMBERED");
  });

  it("shows the readiness steps in order on Next Step and offers the project pages from the rail", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} initialPage="next" />);
    expect(Array.from(document.querySelectorAll("[data-track]")).map((step) => step.getAttribute("data-track"))).toEqual(["folder", "check", "result"]);
    expect(Array.from(document.querySelectorAll("[data-step]")).map((step) => step.getAttribute("data-step"))).toEqual(["folder", "agents", "rules", "wiki", "map"]);
    for (const page of ["next", "wiki", "impact", "working", "verification", "auto", "project-tools"] as const) {
      expect(document.querySelector(`.rail-item[data-page="${page}"]`)).not.toBeNull();
    }
  });
});

describe("Working", () => {
  it("shares one pending snapshot across tabs and keeps the prior evidence visible during a refresh", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const first = deferred<ActivitySnapshotDto>();
    const revisit = deferred<ActivitySnapshotDto>();
    const refresh = deferred<ActivitySnapshotDto>();
    let answer = first.promise;
    t.override.projectActivity = (req) => req.input.kind === "snapshot" ? answer : Promise.resolve(impact(req));
    await mount(<App transport={t} initialPage="working" />);
    await rail("verification");
    expect(kinds(t)).toEqual(["snapshot"]);
    await emit(() => first.resolve(snapshot(sampleProject.id)));
    expect(document.querySelector(".verification")?.textContent).toContain("Gate G1");

    answer = revisit.promise;
    await rail("working");
    await rail("verification");
    expect(kinds(t).filter((kind) => kind === "snapshot")).toHaveLength(2);
    expect(document.querySelector(".verification")?.textContent).toContain("Gate G1");
    expect(document.querySelector(".verification")?.textContent).toContain("Showing the last read while checking for changes");

    answer = refresh.promise;
    await click(button("Check Again"));
    expect(kinds(t).filter((kind) => kind === "snapshot")).toHaveLength(2);
    expect(document.querySelector(".verification")?.textContent).toContain("Gate G1");
    await emit(() => revisit.resolve(snapshot(sampleProject.id, { gates: [gate("G6")] })));
    expect(kinds(t).filter((kind) => kind === "snapshot")).toHaveLength(3);
    expect(document.querySelector(".verification")?.textContent).not.toContain("Gate G6");
    await emit(() => refresh.resolve(snapshot(sampleProject.id, { gates: [gate("G5")] })));
    expect(document.querySelector(".verification")?.textContent).toContain("Gate G5");
    expect(document.querySelector(".verification")?.textContent).not.toContain("Gate G1");
  });

  it("reads leases once and loads both hops of impact, only for the session shown", async () => {
    const t = withActivity(createFakeTransport({ project: sampleProject }));
    await mount(<App transport={t} initialPage="working" />);
    expect(title()).toBe("Working");
    expect(tabs().map((tab) => tab.getAttribute("data-session"))).toEqual(["s1", "s2"]);
    expect(tabs().map((tab) => tab.getAttribute("data-state"))).toEqual(["active", "expired"]);
    expect(selected()).toBe("s1");
    expect(kinds(t)).toEqual(["snapshot", "impact:s1+2"]);
    expect(t.activityRequests.every((req) => req.project_id === sampleProject.id)).toBe(true);
    const panel = document.querySelector<HTMLElement>('[role="tabpanel"]')!;
    expect(panel.querySelector("[data-impact-state]")?.getAttribute("data-impact-state")).toBe("ready");
    expect(panel.textContent).toContain("src/near.ts");
    expect(panel.textContent).toContain("0123456789ab");
    // Relative file names stay text: nothing in the panel navigates to them.
    expect(panel.querySelectorAll("a[href]")).toHaveLength(0);
    // The diagram draws both hops at once, in their own lanes.
    expect(panel.querySelector('[data-lane="first"] [data-node="src/near.ts"]')).not.toBeNull();
    expect(panel.querySelector('[data-lane="second"] [data-node="src/far.ts"]')).not.toBeNull();
    expect(kinds(t)).toEqual(["snapshot", "impact:s1+2"]);
    // The keyboard moves between sessions; the next one loads its own first-order impact.
    tabs()[0]!.focus();
    await emit(() => tabs()[0]!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true })));
    expect(selected()).toBe("s2");
    expect(kinds(t).at(-1)).toBe("impact:s2+2");
  });

  it("follows an overlap decision to the other session's tab", async () => {
    const t = withActivity(createFakeTransport({ project: sampleProject }));
    await mount(<App transport={t} initialPage="working" />);
    const overlap = document.querySelector<HTMLElement>("[data-overlaps] button")!;
    expect(overlap.textContent).toContain("s2");
    await click(overlap);
    expect(selected()).toBe("s2");
  });

  it("tells unavailable, empty, stale and failed reads apart", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectActivity = async (req) => snapshot(req.project_id, { state: "unavailable", reason: "no-source", sessions: [], gates: [] });
    await mount(<App transport={t} initialPage="working" />);
    expect(document.querySelector("[data-activity-state]")?.getAttribute("data-activity-state")).toBe("unavailable");
    expect(document.body.textContent).toContain("This is not the same as no work.");
    expect(document.body.textContent).toContain("no-source");
    await unmount();

    const empty = createFakeTransport({ project: sampleProject });
    empty.override.projectActivity = async (req) => snapshot(req.project_id, { sessions: [], gates: [] });
    await mount(<App transport={empty} initialPage="working" />);
    expect(document.querySelector("[data-activity-state]")?.getAttribute("data-activity-state")).toBe("empty");
    await unmount();

    const stale = createFakeTransport({ project: sampleProject });
    stale.override.projectActivity = async (req) => (req.input.kind === "snapshot" ? snapshot(req.project_id) : impact(req, { state: "stale" }));
    await mount(<App transport={stale} initialPage="working" />);
    expect(document.querySelector("[data-impact-state]")?.getAttribute("data-impact-state")).toBe("stale");
    expect(document.body.textContent).toContain("The map was made for another state of this checkout.");
    await unmount();

    const failed = createFakeTransport({ project: sampleProject });
    failed.override.projectActivity = async () => {
      throw { code: "UI_REPLY_INVALID", message: "OAH could not read this answer, so it is not shown.", hint: null };
    };
    await mount(<App transport={failed} initialPage="working" />);
    expect(document.querySelector('.working [role="alert"]')?.textContent).toContain("UI_REPLY_INVALID");
    expect(tabs()).toHaveLength(0);
  });

  it("drops a reply for the project that was open before a switch", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const held = deferred<ActivitySnapshotDto>();
    t.override.projectActivity = async (req) => (req.project_id === sampleProject.id && req.input.kind === "snapshot" ? held.promise : req.input.kind === "snapshot" ? snapshot(req.project_id, { sessions: [session("o1")], gates: [] }) : impact(req));
    await mount(<App transport={t} initialPage="working" />);
    t.override.projectOpenDialog = async () => other;
    await click(projectButton());
    expect(tabs().map((tab) => tab.getAttribute("data-session"))).toEqual(["o1"]);
    await emit(() => held.resolve(snapshot(sampleProject.id)));
    await flush();
    expect(tabs().map((tab) => tab.getAttribute("data-session"))).toEqual(["o1"]);
    expect(t.activityRequests.filter((req) => req.input.kind === "impact").every((req) => req.project_id === other.id)).toBe(true);
  });
});

describe("Verification", () => {
  it("groups evidence by gate with the ledger's own state, and by session on request", async () => {
    const t = withActivity(createFakeTransport({ project: sampleProject }));
    await mount(<App transport={t} initialPage="verification" />);
    expect(title()).toBe("Verification");
    expect(document.querySelector('[data-group-by="gate"]')?.getAttribute("aria-selected")).toBe("true");
    const row = (id: string) => document.querySelector<HTMLElement>(`[data-gate="${id}"]`)!;
    expect(row("G1").querySelector("[data-stamp]")?.textContent).toBe("Passed");
    expect(row("G3").querySelector("[data-stamp]")?.textContent).toBe("Running");
    expect(row("G4").querySelector("[data-stamp]")?.textContent).toBe("At landing");
    // The session appears only where the ledger recorded one.
    expect(row("G1").querySelector("[data-gate-session]")?.textContent).toContain("s1");
    expect(row("G2").querySelector("[data-gate-session]")).toBeNull();
    expect(document.querySelector(".gate-summary")?.textContent).toContain("Running 1");
    await click(document.querySelector<HTMLButtonElement>('[data-group-by="session"]')!);
    const groups = Array.from(document.querySelectorAll("[data-session-group]")).map((node) => node.getAttribute("data-session-group"));
    expect(groups).toEqual(expect.arrayContaining(["s1", "s2"]));
    expect(document.querySelectorAll("[data-gate]")).toHaveLength(4);
  });

  it("opens from a session's evidence button already grouped by that session", async () => {
    const t = withActivity(createFakeTransport({ project: sampleProject }));
    await mount(<App transport={t} initialPage="working" />);
    await click(Array.from(document.querySelectorAll<HTMLButtonElement>(".activity-links button")).find((node) => node.textContent?.startsWith("Evidence for this session"))!);
    expect(title()).toBe("Verification");
    expect(document.querySelector('[data-group-by="session"]')?.getAttribute("aria-selected")).toBe("true");
  });
});

describe("Auto Progress", () => {
  it("states the source CLI dependency and routes the rules step to Rules Sync", async () => {
    const t = withActivity(createFakeTransport({ project: sampleProject }));
    await mount(<App transport={t} initialPage="auto" />);
    expect(document.querySelector("[data-needs-source-cli]")?.textContent).toContain("source CLI");
    expect(document.querySelector(".auto-progress")?.textContent).toContain("1 passed, 1 failed, 1 running, 0 not run, 1 at landing.");
    expect(document.querySelector(".auto-progress")?.textContent).toContain("1 active, 1 expired.");
    const before = t.calls.length;
    const steps = Array.from(document.querySelectorAll(".auto-step"));
    expect(steps.length).toBeGreaterThanOrEqual(4);
    await click(Array.from(document.querySelectorAll<HTMLButtonElement>(".auto-step button")).find((node) => node.textContent === "Preview or Apply Rules")!);
    expect(title()).toBe("Team Workflow");
    // Nothing runs project code: no start of any run was asked for.
    expect(t.calls.slice(before).filter((call) => call.startsWith("start_"))).toEqual([]);
  });
});

describe("automatic Jev on this device", () => {
  it("turns on with one device request and trusts only the reply", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} initialPage="settings" />);
    await settingsTab("jev");
    const toggle = document.getElementById("jev-auto-toggle") as HTMLInputElement;
    expect(toggle.checked).toBe(false);
    await click(toggle);
    expect(t.deviceJevRequests.filter((req) => req.kind.startsWith("auto-")).map((req) => req.kind)).toEqual(["auto-status", "auto-enable"]);
    expect((document.getElementById("jev-auto-toggle") as HTMLInputElement).checked).toBe(true);
    // The device page reads no project's approvals: those are reviewed on the project's own Project Tools page.
    expect(t.jevRequests).toEqual([]);
  });

  it("names the open project and links to its approvals, reading none of them when projects open or switch", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} initialPage="settings" />);
    await settingsTab("jev");
    const projectRow = () => document.querySelector<HTMLElement>('[data-row="jev-project"]');
    expect(projectRow()?.getAttribute("data-project")).toBe(sampleProject.id);
    t.override.projectOpenDialog = async () => other;
    await click(projectButton());
    await rail("home");
    await rail("settings");
    await settingsTab("jev");
    expect(projectRow()?.getAttribute("data-project")).toBe(other.id);
    expect(t.jevRequests).toEqual([]);
    // Its one link opens Project Tools, where the approvals are read.
    await click(projectRow()!.querySelector<HTMLElement>('[data-open-project="jev"]')!);
    expect(document.querySelector("h1")?.textContent).toBe("Project Settings");
    expect(t.jevRequests).toEqual([{ project_id: other.id, input: { kind: "status" } }]);
  });
});
