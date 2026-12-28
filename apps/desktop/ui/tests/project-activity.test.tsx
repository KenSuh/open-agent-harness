// 한국어: 홈·최근 프로젝트·다음 할 일·프로젝트 활동(작업 중·검증)·슈퍼바이저 역할 분리·Jev 자동 사용 화면 테스트 — 가짜 전송 계층만 쓴다.
import { afterEach, describe, expect, it } from "vitest";
import { App, type Page } from "../src/App";
import type { ActivityImpactDto, ActivitySnapshotDto, GateRow, ProjectActivityReq, SessionRow } from "../src/projectActivity";
import type { ProjectDto } from "../src/contract";
import { button, click, emit, flush, mount, projectButton, settingsTab, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleAgents, sampleProject, sampleProjectTools, sampleSettings, sampleWiki, type FakeTransport } from "./support/fakeTransport";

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

  it("shows the readiness steps in order on Next Step and offers the 8 project pages without Auto Progress", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} initialPage="next" />);
    expect(Array.from(document.querySelectorAll("[data-track]")).map((step) => step.getAttribute("data-track"))).toEqual(["folder", "check", "result"]);
    expect(Array.from(document.querySelectorAll("[data-step]")).map((step) => step.getAttribute("data-step"))).toEqual(["folder", "agents", "rules", "wiki", "map", "mcp"]);
    const projectPages = ["next", "supervisor", "wiki", "impact", "working", "verification", "team-workflow", "project-tools"] as const;
    for (const page of projectPages) {
      expect(document.querySelector(`.rail-item[data-page="${page}"]`)).not.toBeNull();
    }
    expect(document.querySelector('.rail-item[data-page="auto"]')).toBeNull();
    const projectGroup = Array.from(document.querySelectorAll('.rail-group[aria-label="This project"] .rail-item')).map((node) => node.getAttribute("data-page"));
    expect(projectGroup).toEqual([...projectPages]);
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

  it("explains expired-session impact clearly without Open Impact Map and lets the user release the expired lease", async () => {
    const t = createFakeTransport({ project: sampleProject });
    let released = false;
    t.override.projectActivity = async (req) => {
      if (req.input.kind === "snapshot") {
        return snapshot(req.project_id, {
          sessions: released ? [] : [session("exp1", { task: "old-task", state: "expired" })],
          gates: [],
        });
      }
      return impact(req, { state: "unavailable", reason: "session-expired", changed: [] });
    };
    t.override.projectReleaseLease = async () => {
      released = true;
    };
    await mount(<App transport={t} initialPage="working" />);
    const block = document.querySelector<HTMLElement>('[data-impact-state="unavailable"]')!;
    expect(block.hasAttribute("data-session-expired")).toBe(true);
    expect(block.textContent).toContain("This session's lease has expired, so its impact is not shown.");
    expect(block.textContent).not.toContain("trustworthy Impact Map");
    expect(block.querySelector("button")).toBeNull();

    const releaseBtn = document.querySelector<HTMLButtonElement>('[data-lead-release-lease="exp1"]')!;
    expect(releaseBtn.textContent).toBe("Release Lease");
    await click(releaseBtn);
    await flush();
    expect(t.releaseLeaseRequests).toEqual([
      { project_id: sampleProject.id, session_id: "exp1", task: "old-task" },
    ]);
    expect(document.querySelector('[data-activity-state="empty"]')).not.toBeNull();
    await unmount();

    // Korean copy check
    const ko = createFakeTransport({ project: sampleProject });
    ko.override.settingsGet = async () => ({ ...sampleSettings, ui: { theme: "auto", quick_start_dismissed: true, language: "ko" } });
    ko.override.projectActivity = async (req) =>
      req.input.kind === "snapshot"
        ? snapshot(req.project_id, { sessions: [session("exp1", { task: "old-task", state: "expired" })], gates: [] })
        : impact(req, { state: "unavailable", reason: "session-expired", changed: [] });
    await mount(<App transport={ko} initialPage="working" />);
    await flush();
    expect(document.querySelector('[data-impact-state="unavailable"]')?.textContent).toContain(
      "이 세션의 리스가 만료되어 영향 범위를 표시하지 않습니다.",
    );
    expect(document.querySelector('[data-lead-release-lease="exp1"]')?.textContent).toBe("리스 해제");
  });

  it("refreshes Working automatically when supervisor-changed fires after background reconciliation", async () => {
    const t = createFakeTransport({ project: sampleProject });
    let reconciled = false;
    t.override.projectActivity = async (req) => {
      if (req.input.kind === "snapshot") {
        return snapshot(req.project_id, {
          sessions: reconciled ? [] : [session("exp1", { task: "landed-task", state: "expired" })],
          gates: [],
        });
      }
      return impact(req, { state: "unavailable", reason: "session-expired", changed: [] });
    };
    await mount(<App transport={t} initialPage="working" />);
    expect(tabs().map((tab) => tab.getAttribute("data-session"))).toEqual(["exp1"]);

    reconciled = true;
    await emit(() => t.emitSupervisorChanged());
    await flush();
    expect(document.querySelector('[data-activity-state="empty"]')).not.toBeNull();
    expect(tabs()).toHaveLength(0);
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

describe("Next Step vs Supervisor role split and Auto Progress removal", () => {
  it("omits duplicate Auto Progress / 자동 진행 from the sidebar in EN and KO", async () => {
    const en = createFakeTransport({ project: sampleProject });
    await mount(<App transport={en} initialPage="next" />);
    const enRail = Array.from(document.querySelectorAll("nav.rail button")).map((node) => node.textContent);
    expect(enRail).not.toContain("Auto Progress");
    expect(enRail).toContain("Next Step");
    expect(enRail).toContain("Supervisor");
    expect(document.querySelector('.rail-item[data-page="auto"]')).toBeNull();
    await unmount();

    const ko = createFakeTransport({ project: sampleProject });
    ko.override.settingsGet = async () => ({ ...sampleSettings, ui: { theme: "auto", quick_start_dismissed: true, language: "ko" } });
    await mount(<App transport={ko} initialPage="next" />);
    await flush();
    const koRail = Array.from(document.querySelectorAll("nav.rail button")).map((node) => node.textContent);
    expect(koRail).not.toContain("자동 진행");
    expect(koRail).toContain("다음 할 일");
    expect(koRail).toContain("슈퍼바이저");
    expect(document.querySelector('.rail-item[data-page="auto"]')).toBeNull();
  });

  it("redirects legacy initialPage='auto' cleanly to Supervisor with no outdated source CLI banner", async () => {
    const t = withActivity(createFakeTransport({ project: sampleProject }));
    await mount(<App transport={t} initialPage="auto" />);
    await flush();
    expect(title()).toBe("Supervisor");
    expect(document.querySelector("main.content")?.getAttribute("data-page")).toBe("supervisor");
    expect(document.querySelector("[data-needs-source-cli]")).toBeNull();
    expect(document.querySelector(".auto-progress")).toBeNull();
    expect(document.body.textContent).not.toContain("Automatic leases and gate runs need the source CLI");
    expect(document.body.textContent).not.toContain("OAH never runs project code by itself");
    expect(document.querySelector("[data-supervisor-mcp]")?.textContent).toContain("oah mcp serve");
  });

  it("keeps Next Step focused on readiness (including MCP) and routes directly to Supervisor once ready", async () => {
    const t = withActivity(createFakeTransport({ project: sampleProject }));
    t.agents = [{ ...sampleAgents.codexSignedOut, installed: true, sign_in: "signed-in" }];
    t.override.rulesCheck = async () => ({ synced: true, drift: [], writes: [], error: null });
    t.override.projectWikiOverview = async (req) => ({ ...sampleWiki.overviewReady, project_id: req.project_id });
    t.override.projectToolsStatus = async (req) => ({
      ...sampleProjectTools,
      project_id: req.project_id,
      tools: sampleProjectTools.tools.map((tool) => (tool.id === "impact-map" ? { ...tool, status: "ready" as const } : tool)),
    });
    await mount(<App transport={t} initialPage="next" />);
    await flush();
    expect(title()).toBe("Next Step");
    expect(document.querySelector("[data-needs-source-cli]")).toBeNull();
    expect(document.querySelector('[data-step="mcp"]')?.textContent).toContain("oah mcp serve");
    expect(document.querySelector('[data-step="mcp"]')?.getAttribute("data-tone")).toBe("done");
    expect(document.querySelector(".home-next")?.getAttribute("data-next")).toBe("supervisor");
    expect(document.querySelector("[data-home-next]")?.textContent).toBe("Open Supervisor");
    await click(document.querySelector<HTMLButtonElement>("[data-home-next]")!);
    await flush();
    expect(title()).toBe("Supervisor");
    await unmount();

    // When the bundled CLI for oah mcp serve is missing, Next Step flags the MCP step and routes to Settings -> General.
    const missingCli = createFakeTransport({ project: sampleProject });
    missingCli.override.appInfo = async () => ({
      ...(await createFakeTransport().appInfo()),
      cli: { state: "missing", path: "~/.oah/bin/oah", version: null },
    });
    await mount(<App transport={missingCli} initialPage="next" />);
    await flush();
    const mcpStep = document.querySelector<HTMLElement>('[data-step="mcp"]')!;
    expect(mcpStep.getAttribute("data-tone")).toBe("attention");
    expect(mcpStep.textContent).toContain("oah mcp serve");
    await click(mcpStep.querySelector<HTMLButtonElement>("button")!);
    expect(title()).toBe("Settings");
    expect(document.querySelector('[data-settings-panel="general"]')).not.toBeNull();
  });

  it("surfaces app_info errors on Next Step MCP readiness with attention tone and recovery action in EN and KO", async () => {
    const errTransport = createFakeTransport({ project: sampleProject });
    errTransport.agents = [{ ...sampleAgents.codexSignedOut, installed: true, sign_in: "signed-in" }];
    errTransport.override.rulesCheck = async () => ({ synced: true, drift: [], writes: [], error: null });
    errTransport.override.projectWikiOverview = async (req) => ({ ...sampleWiki.overviewReady, project_id: req.project_id });
    errTransport.override.projectToolsStatus = async (req) => ({
      ...sampleProjectTools,
      project_id: req.project_id,
      tools: sampleProjectTools.tools.map((tool) => (tool.id === "impact-map" ? { ...tool, status: "ready" as const } : tool)),
    });
    errTransport.override.appInfo = async () => {
      throw { code: "OAH_APP_INFO_FAILED", message: "Could not read app info.", hint: null };
    };
    await mount(<App transport={errTransport} initialPage="next" />);
    await flush();
    const mcpStep = document.querySelector<HTMLElement>('[data-step="mcp"]')!;
    expect(mcpStep.getAttribute("data-tone")).toBe("attention");
    expect(mcpStep.textContent).toContain("Could not check the bundled CLI");
    expect(mcpStep.textContent).toContain("oah mcp serve");
    expect(mcpStep.textContent).not.toContain("Checking bundled CLI");
    expect(document.querySelector(".home-next")?.getAttribute("data-next")).toBe("mcp");
    const recovery = mcpStep.querySelector<HTMLButtonElement>("button")!;
    expect(recovery.textContent).toBe("Open Settings");
    await click(recovery);
    expect(title()).toBe("Settings");
    expect(document.querySelector('[data-settings-panel="general"]')).not.toBeNull();
    await unmount();

    const koErr = createFakeTransport({ project: sampleProject });
    koErr.override.settingsGet = async () => ({ ...sampleSettings, ui: { theme: "auto", quick_start_dismissed: true, language: "ko" } });
    koErr.override.appInfo = async () => {
      throw { code: "OAH_APP_INFO_FAILED", message: "Could not read app info.", hint: null };
    };
    await mount(<App transport={koErr} initialPage="next" />);
    await flush();
    const koMcp = document.querySelector<HTMLElement>('[data-step="mcp"]')!;
    expect(koMcp.getAttribute("data-tone")).toBe("attention");
    expect(koMcp.textContent).toContain("oah mcp serve용 내장 CLI를 확인하지 못했습니다.");
    expect(koMcp.textContent).not.toContain("확인하는 중");
    expect(koMcp.querySelector<HTMLButtonElement>("button")?.textContent).toBe("설정 열기");
  });

  it("keeps Verification runnable gate guidance accurate without overclaiming automatic execution or trailing Korean colon", async () => {
    const t = withActivity(createFakeTransport({ project: sampleProject }));
    await mount(<App transport={t} initialPage="verification" />);
    await flush();
    await click(document.querySelector<HTMLButtonElement>('[data-gate="G2"] [data-gate-action]')!);
    const enDetail = document.querySelector<HTMLElement>('[data-gate-detail="G2"]')!;
    expect(enDetail.textContent).toContain("Connected agents record gate checks through OAH when they verify work.");
    expect(enDetail.textContent).not.toContain("automatically");
    await unmount();

    const ko = withActivity(createFakeTransport({ project: sampleProject }));
    ko.override.settingsGet = async () => ({ ...sampleSettings, ui: { theme: "auto", quick_start_dismissed: true, language: "ko" } });
    await mount(<App transport={ko} initialPage="verification" />);
    await flush();
    await click(document.querySelector<HTMLButtonElement>('[data-gate="G2"] [data-gate-action]')!);
    const koDetail = document.querySelector<HTMLElement>('[data-gate-detail="G2"]')!;
    expect(koDetail.textContent).toContain("연결된 에이전트는 작업을 검증할 때 OAH로 게이트 결과를 기록합니다. 터미널에서 직접 실행하려면 아래 명령을 사용하세요.");
    expect(koDetail.textContent).not.toContain("자동으로");
    expect(koDetail.textContent).not.toContain("사용하세요:");
  });

  it("presents Supervisor as the live automation hub with leases & gates summary links to Working and Verification in EN and KO", async () => {
    const t = withActivity(createFakeTransport({ project: sampleProject }));
    await mount(<App transport={t} initialPage="supervisor" />);
    await flush();
    expect(title()).toBe("Supervisor");
    expect(document.querySelector("[data-supervisor-lede]")?.textContent).toContain("oah mcp serve");
    expect(document.querySelector("[data-supervisor-autostart]")?.textContent).toBe("Auto-start on");
    expect(document.querySelector("[data-supervisor-leases]")?.textContent).toContain("1 active, 1 expired.");
    expect(document.querySelector("[data-supervisor-gates]")?.textContent).toContain("1 passed, 1 failed, 1 running, 0 not run, 1 at landing.");
    expect(document.body.textContent).not.toContain("Automatic leases and gate runs need the source CLI");

    await click(document.querySelector<HTMLButtonElement>("[data-supervisor-open-working]")!);
    expect(title()).toBe("Working");
    await rail("supervisor");
    await click(document.querySelector<HTMLButtonElement>("[data-supervisor-open-verification]")!);
    expect(title()).toBe("Verification");
    await unmount();

    const ko = withActivity(createFakeTransport({ project: sampleProject }));
    ko.override.settingsGet = async () => ({ ...sampleSettings, ui: { theme: "auto", quick_start_dismissed: true, language: "ko" } });
    await mount(<App transport={ko} initialPage="supervisor" />);
    await flush();
    expect(title()).toBe("슈퍼바이저");
    expect(document.querySelector("[data-supervisor-lede]")?.textContent).toContain("실시간 자동 오케스트레이션 허브");
    expect(document.querySelector("[data-supervisor-autostart]")?.textContent).toBe("자동 시작 켜짐");
    expect(document.querySelector("[data-supervisor-mcp]")?.textContent).toContain("oah mcp serve");
    expect(document.querySelector("[data-supervisor-leases]")?.textContent).toContain("진행 중 1개, 만료 1개.");
    expect(document.querySelector("[data-supervisor-gates]")?.textContent).toContain("통과 1개, 실패 1개, 실행 중 1개, 미실행 0개, 착지 때 실행 1개.");
    expect(document.body.textContent).not.toContain("승인된 게이트 도구를 갖춘 소스 CLI");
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
