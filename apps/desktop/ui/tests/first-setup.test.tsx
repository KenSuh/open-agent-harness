// 한국어: 첫 설정 흐름 테스트 — 폴더 선택 뒤 에이전트·규칙·준비 결과를 실제 응답으로 보이고, 건너뛴 로그인·규칙은 완료로 보이지 않으며, 제목 표시줄 준비 상태가 준비 결과로 가는지 본다.
import { afterEach, expect, it } from "vitest";
import { App } from "../src/App";
import type { ImpactMapRunDto, ImpactMapRunReq, ProjectWikiDto, TaskEvent, WorkflowDto, WorkflowProjectReq } from "../src/contract";
import { button, click, emit, mount, unmount } from "./support/dom";
import { createFakeTransport, sampleAgents, sampleProject, sampleProjectTools, sampleWiki, sampleWorkflow, type FakeTransport } from "./support/fakeTransport";

afterEach(unmount);

const q = (selector: string) => document.querySelector<HTMLElement>(selector);
const step = () => q("[data-setup-step]")?.getAttribute("data-setup-step") ?? null;
const title = () => document.getElementById("page-title")?.textContent;
const trackOf = (key: string) => q(`.track [data-track="${key}"]`)!;
const synced: WorkflowDto = {
  ...sampleWorkflow.legacy,
  config_format: "current",
  upgrade_warning: null,
  rules: { synced: true, drift: [], writes: [], error: null },
};

async function started(t: FakeTransport) {
  t.agents = [sampleAgents.codexSignedOut];
  await mount(<App transport={t} />);
  await emit(() => t.emitProbe({ event: "done", data: t.agents }));
  await click(q("[data-home-open]")!);
}

it("leads a folder picked on Start through agents and rules to the preparation result, and a skip stays visible as left to do", async () => {
  const t = createFakeTransport();
  await started(t);
  expect(title()).toBe("First setup");
  expect(step()).toBe("agents");
  // The agents are the ones the stages name, in stage order, each with the stages it has and its checked state.
  expect(Array.from(document.querySelectorAll("[data-setup-agent]")).map((row) => row.getAttribute("data-setup-agent"))).toEqual(["claude", "codex"]);
  expect(q('[data-setup-agent="claude"] .seal')?.textContent).toBe("Signed in");
  expect(q('[data-setup-agent="claude"] .chip')?.textContent).toBe("Design · Write Code");
  // The preparation seal reads with the project it describes; the title-bar shortcuts stay.
  expect(q(".titlebar-project .project-context + .prep-status")).not.toBeNull();
  expect(q("#graph-launch-database")).not.toBeNull();
  expect(q('[data-setup-agent="codex"] .chip')?.textContent).toBe("Code Review · Fix Issues");
  expect(q('[data-setup-agent="codex"] .seal')?.textContent).toBe("Not signed in");
  expect(q('[data-setup-agent="codex"] code')?.textContent).toBe("codex login");
  expect(trackOf("project").className).toBe("done");
  expect(trackOf("agents").getAttribute("aria-current")).toBe("step");
  // Check Again asks only that agent's sign-in again.
  await click(q('[data-setup-agent="codex"] [data-setup-recheck]')!);
  expect(t.probeRequests.at(-1)).toEqual({ agents: ["codex"], sign_in: true, focus: false });
  await emit(() => t.emitProbe({ event: "done", data: t.agents }));

  await click(q("[data-setup-skip]")!);
  expect(step()).toBe("rules");
  // What a sync would write and the stage assignment come from the project's answer, with the settings upgrade said first.
  expect(Array.from(document.querySelectorAll("[data-setup-write]")).map((row) => row.getAttribute("data-setup-write"))).toEqual(["AGENTS.md", "CLAUDE.md"]);
  expect(q("[data-setup-upgrade]")).not.toBeNull();
  expect(Array.from(document.querySelectorAll("[data-setup-stage]")).map((row) => row.getAttribute("data-setup-stage"))).toEqual(["plan", "build", "review", "fix"]);
  expect(q("[data-setup-apply]")?.textContent).toBe("Upgrade settings and apply");

  await click(q("[data-setup-later]")!);
  expect(step()).toBe("result");
  expect(t.calls).not.toContain("rules_sync");
  // Nothing skipped is shown as done: the sign-in leads, the rules row says not applied, and both strip steps say so.
  expect(q("[data-setup-lead]")?.getAttribute("data-setup-lead")).toBe("sign-in");
  expect(q('[data-step="rules"] .seal')?.textContent).toBe("Not applied");
  expect(trackOf("agents").className).toBe("blocked");
  expect(trackOf("rules").className).toBe("blocked");

  await click(q("[data-setup-done]")!);
  expect(title()).toBe("Next Step");
});

it("applies the rules only on the button, with the upgrade approval it showed, and reads the result again", async () => {
  const t = createFakeTransport();
  await started(t);
  await click(q("[data-setup-next]")!);
  t.override.rulesSync = async () => ({ synced: false, written: [], error: { code: "OAH_RULES_DRIFT", message: "AGENTS.md differs.", hint: null } });
  await click(q("[data-setup-apply]")!);
  expect(t.workflowRequests.at(-1)).toEqual({ project_id: sampleProject.id, input: { approve_upgrade: sampleWorkflow.legacy.config_sha256, register_mcp: true } });
  expect(step()).toBe("rules");
  expect(q(".first-setup [role=alert]")?.textContent).toContain("OAH_RULES_DRIFT");

  t.override.rulesSync = async () => {
    t.override.sectionsShow = async () => synced;
    return { synced: true, written: [], error: null };
  };
  await click(q("[data-setup-apply]")!);
  expect(step()).toBe("result");
  expect(q('[data-step="rules"] .seal')?.textContent).toBe("Synced");
  expect(trackOf("rules").className).toBe("done");
  // The sample project's wiki and map were never prepared: the result says so instead of announcing it is done.
  expect(q('.prep-ledger [data-step="wiki"]')?.getAttribute("data-status")).not.toBe("done");
  // This project's wiki needs attention, so the result names what is left and never says it is done.
  expect(q(".first-setup .headline")?.textContent).toBe("2 things are left");
});

it("opens the preparation result from the title bar, where the wiki and the map rows lead to their pages", async () => {
  const t = createFakeTransport();
  t.override.projectWikiOverview = async ({ project_id }: WorkflowProjectReq) => ({ ...(sampleWiki.overviewReady as ProjectWikiDto), project_id });
  t.override.projectToolsStatus = async ({ project_id }: WorkflowProjectReq) => ({
    project_id,
    tools: sampleProjectTools.tools.map((card) => (card.id === "impact-map" ? { ...card, state: "ready" } : card)),
  });
  const runs: ((event: TaskEvent<ImpactMapRunDto>) => void)[] = [];
  const reqs: WorkflowProjectReq<ImpactMapRunReq>[] = [];
  t.override.startImpactMap = async (req, onEvent) => {
    reqs.push(req);
    runs.push(onEvent);
    return "impact-1";
  };
  await started(t);
  await emit(() => runs[0]!({ event: "done", data: { project_id: reqs[0]!.project_id, action: reqs[0]!.input.action, changed: false, graph: "absent", refusal: null } }));
  await click(button("Home"));
  await click(q(".prep-status")!);
  expect(step()).toBe("result");
  expect(q('.prep-ledger [data-step="wiki"] .seal')?.textContent).toBe("Complete");
  expect(q('.prep-ledger [data-step="impact-map"] .seal')?.textContent).toBe("Complete");
  await click(q(".prep-ledger [data-prep-map-open]")!);
  expect(title()).toBe("Impact Map");
  await click(q(".prep-status")!);
  await click(q("#project-prep-wiki-action")!);
  expect(title()).toBe("Wiki");
});

it("says a restored project that was never prepared is not prepared, also after the rules are applied", async () => {
  const t = createFakeTransport({ project: sampleProject });
  t.override.projectWikiOverview = async ({ project_id }: WorkflowProjectReq) => ({ ...(sampleWiki.overviewNone as ProjectWikiDto), project_id });
  await mount(<App transport={t} />);
  await emit(() => t.emitProbe({ event: "done", data: t.agents }));
  await click(q(".prep-status")!);
  expect(step()).toBe("result");
  expect(q('.prep-ledger [data-step="wiki"]')?.getAttribute("data-status")).toBe("waiting");
  expect(q(".first-setup .headline")?.textContent).toBe("This project is not prepared yet");
  await click(q('[data-step="rules"] .side button')!);
  expect(step()).toBe("rules");
  t.override.rulesSync = async () => {
    t.override.sectionsShow = async () => synced;
    return { synced: true, written: [], error: null };
  };
  await click(q("[data-setup-apply]")!);
  expect(step()).toBe("result");
  expect(q('[data-step="rules"] .seal')?.textContent).toBe("Synced");
  expect(q(".first-setup .headline")?.textContent).toBe("This project is not prepared yet");
  expect(q(".first-setup .lede")?.textContent).toContain("not prepared on this computer yet");
});

it("sends register_mcp: false when unchecked in legacy and current formats, and subsequent ordinary workflow sync omits register_mcp", async () => {
  // 1. Legacy format unchecked opt-out.
  const tLegacy = createFakeTransport();
  await started(tLegacy);
  await click(q("[data-setup-next]")!);
  const checkboxLegacy = q("[data-setup-mcp]") as HTMLInputElement;
  expect(checkboxLegacy.checked).toBe(true);
  expect(checkboxLegacy.closest("label")?.textContent?.replace(/\s+/g, " ").trim()).toBe(
    "Register oah mcp serve in detected agent configs",
  );
  await click(checkboxLegacy);
  expect(checkboxLegacy.checked).toBe(false);
  tLegacy.override.rulesSync = async () => {
    tLegacy.override.sectionsShow = async () => synced;
    return { synced: true, written: [], error: null };
  };
  await click(q("[data-setup-apply]")!);
  expect(tLegacy.workflowRequests.at(-1)).toEqual({
    project_id: sampleProject.id,
    input: { approve_upgrade: sampleWorkflow.legacy.config_sha256, register_mcp: false },
  });
  expect(step()).toBe("result");
  await unmount();

  // 2. Current format (unsynced rules, no legacy upgrade) unchecked opt-out + subsequent ordinary Sync now.
  const currentUnsynced: WorkflowDto = {
    ...sampleWorkflow.legacy,
    config_format: "current",
    upgrade_warning: null,
  };
  const tCurrent = createFakeTransport();
  tCurrent.override.sectionsShow = async () => currentUnsynced;
  await started(tCurrent);
  await click(q("[data-setup-next]")!);
  const checkboxCurrent = q("[data-setup-mcp]") as HTMLInputElement;
  expect(checkboxCurrent.checked).toBe(true);
  await click(checkboxCurrent);
  expect(checkboxCurrent.checked).toBe(false);
  tCurrent.override.rulesSync = async () => {
    tCurrent.override.sectionsShow = async () => currentUnsynced;
    return { synced: true, written: [], error: null };
  };
  await click(q("[data-setup-apply]")!);
  expect(tCurrent.workflowRequests.at(-1)).toEqual({
    project_id: sampleProject.id,
    input: { register_mcp: false },
  });

  // Navigate to Team Workflow and trigger an ordinary Sync now: it must omit register_mcp.
  await click(q('.rail-item[data-page="team-workflow"]')!);
  const syncBtn = button("Sync now");
  await click(syncBtn);
  expect(tCurrent.workflowRequests.at(-1)).toEqual({
    project_id: sampleProject.id,
    input: {},
  });
});

it("surfaces partial MCP registration failure without advancing and allows retry even after rules are synced", async () => {
  const t = createFakeTransport();
  await started(t);
  await click(q("[data-setup-next]")!);

  t.override.rulesSync = async () => {
    t.override.sectionsShow = async () => synced;
    return {
      synced: true,
      written: [],
      error: null,
      mcp: {
        ok: false,
        command: "~/.oah/bin/oah",
        targets: [
          {
            target: "claude",
            label: "Claude Code",
            path: "~/.claude.json",
            action: "failed",
            error: "malformed JSON configuration",
          },
          {
            target: "cursor",
            label: "Cursor",
            path: "~/.cursor/mcp.json",
            action: "created",
          },
        ],
      },
    };
  };

  await click(q("[data-setup-apply]")!);
  // Must remain on Rules step (do not advance when MCP registration failed) and show per-target outcomes.
  expect(step()).toBe("rules");
  expect(q('[data-setup-mcp-result="partial"]')).not.toBeNull();
  expect(q('[data-setup-mcp-target="claude"]')?.getAttribute("data-setup-mcp-action")).toBe("failed");
  expect(q('[data-setup-mcp-target="claude"]')?.textContent).toContain("malformed JSON configuration");
  expect(q('[data-setup-mcp-target="cursor"]')?.getAttribute("data-setup-mcp-action")).toBe("created");

  // Even though rules are now synced, the MCP checkbox and Retry button stay available.
  expect(q("[data-setup-mcp]")).not.toBeNull();
  const retryBtn = q("[data-setup-mcp-retry]")!;
  expect(retryBtn.textContent).toContain("Retry MCP registration");

  t.override.rulesSync = async () => ({
    synced: true,
    written: [],
    error: null,
    mcp: {
      ok: true,
      command: "~/.oah/bin/oah",
      targets: [
        { target: "claude", label: "Claude Code", path: "~/.claude.json", action: "updated" },
        { target: "cursor", label: "Cursor", path: "~/.cursor/mcp.json", action: "already_configured" },
      ],
    },
  });

  await click(retryBtn);
  expect(t.workflowRequests.at(-1)).toEqual({
    project_id: sampleProject.id,
    input: { register_mcp: true },
  });
  expect(q('[data-setup-mcp-result="ok"]')).not.toBeNull();
  expect(q('[data-setup-mcp-target="claude"]')?.getAttribute("data-setup-mcp-action")).toBe("updated");
});

it("renders the localized accessible MCP registration label in Korean", async () => {
  const t = createFakeTransport();
  t.override.settingsGet = async () => ({
    schema_version: 1,
    cli: { installed: true, state: "installed", path: "~/.oah/bin/oah", on_path: true, bundled_version: "1.9.0", installed_version: "1.9.0" },
    ui: { theme: "system", language: "ko" },
    jev: { has_key: false, default_auto: false },
    bridge: { enabled: false, mode: "off", worker_projects: [] },
    context_mode: { enabled: false },
  } as unknown as Awaited<ReturnType<FakeTransport["settingsGet"]>>);
  await started(t);
  await click(q("[data-setup-next]")!);
  const checkbox = q("[data-setup-mcp]") as HTMLInputElement;
  expect(checkbox).not.toBeNull();
  expect(checkbox.closest("label")?.textContent?.replace(/\s+/g, " ").trim()).toBe(
    "감지된 에이전트 설정에 oah mcp serve 등록",
  );
});
