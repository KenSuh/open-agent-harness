// 한국어: 운영 Tauri 전송 계층 단독 테스트 — @tauri-apps/api 를 가짜로 바꿔 명령 이름·req 형태만 확인한다(네이티브 통합 아님).
import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
class FakeChannel {
  onmessage: ((message: unknown) => void) | null = null;
}
const listen = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: FakeChannel }));
vi.mock("@tauri-apps/api/event", () => ({ listen }));

const { createTauriTransport } = await import("../src/transport/tauri");

beforeEach(() => {
  invoke.mockReset();
  listen.mockReset();
});

describe("tauri transport (standalone, mocked @tauri-apps/api)", () => {
  it("calls apply_project_skill with the request fields under req", async () => {
    invoke.mockResolvedValue({ status: "installed", review_id: "rec-1" });
    const req = { project: "p1", engine: "codex" as const, review_id: "rec-1", expected_review_id: null, acknowledge_warnings: false };
    expect(await createTauriTransport().applyProjectSkill(req)).toEqual({ status: "installed", review_id: "rec-1" });
    expect(invoke.mock.calls).toEqual([["apply_project_skill", { req }]]);
    invoke.mockRejectedValue({ code: "OAH_X", message: "no", hint: null });
    await expect(createTauriTransport().applyProjectSkill(req)).rejects.toEqual({ code: "OAH_X", message: "no", hint: null });
  });

  it("calls agent_maintenance with the agent, action and model under req, and capability checks through the agents probe", async () => {
    invoke.mockResolvedValue({ state: "done", current_model: "provider/model-large" });
    const t = createTauriTransport();
    const req = { agent: "cursor" as const, action: "use-model" as const, model: "provider/model-large" };
    expect(await t.agentMaintenance(req)).toEqual({ state: "done", current_model: "provider/model-large" });
    expect(invoke.mock.calls).toEqual([["agent_maintenance", { req }]]);
    invoke.mockReset();
    invoke.mockResolvedValue("probe-1");
    const probe = { agents: ["cursor" as const], focus: false, capability_checks: ["detect" as const, "sign_in" as const] };
    await t.startAgentsProbe(probe, () => undefined);
    expect(invoke.mock.calls[0]![0]).toBe("start_agents_probe");
    expect(invoke.mock.calls[0]![1].req).toEqual(probe);
    invoke.mockRejectedValue({ code: "OAH_X", message: "no", hint: null });
    await expect(t.agentMaintenance(req)).rejects.toEqual({ code: "OAH_X", message: "no", hint: null });
  });

  it("calls project_tools_status with the project id under req", async () => {
    const answer = { project_id: "p1", tools: [] };
    invoke.mockResolvedValue(answer);
    const req = { project_id: "p1", input: {} };
    expect(await createTauriTransport().projectToolsStatus(req)).toEqual(answer);
    expect(invoke.mock.calls).toEqual([["project_tools_status", { req }]]);
  });

  it("calls project_tools_plan and project_tools_apply with the project id and input under req", async () => {
    invoke.mockResolvedValue(null);
    const t = createTauriTransport();
    const edits = [{ kind: "wiki-dir" as const, value: "notes" }];
    await t.projectToolsPlan({ project_id: "p1", input: { edits } });
    await t.projectToolsApply({ project_id: "p1", input: { edits, plan_id: "plan-1", approve_upgrade: "abc" } });
    expect(invoke.mock.calls).toEqual([
      ["project_tools_plan", { req: { project_id: "p1", input: { edits } } }],
      ["project_tools_apply", { req: { project_id: "p1", input: { edits, plan_id: "plan-1", approve_upgrade: "abc" } } }],
    ]);
  });

  it("calls the Project Wiki commands with the project id and input under req, and a Channel for the apply", async () => {
    invoke.mockResolvedValue(null);
    const t = createTauriTransport();
    const request = { action: "setup" as const, selected: "notes", today: null };
    await t.projectWikiOverview({ project_id: "p1", input: {} });
    await t.projectWikiPlan({ project_id: "p1", input: request });
    await t.projectWikiSearch({ project_id: "p1", input: { dir: null, query: "plan", max_hits: null } });
    expect(invoke.mock.calls).toEqual([
      ["project_wiki_overview", { req: { project_id: "p1", input: {} } }],
      ["project_wiki_plan", { req: { project_id: "p1", input: request } }],
      ["project_wiki_search", { req: { project_id: "p1", input: { dir: null, query: "plan", max_hits: null } } }],
    ]);
    invoke.mockReset();
    invoke.mockResolvedValue("task-3");
    const received: unknown[] = [];
    const apply = { project_id: "p1", input: { request: { ...request, today: "2026-01-02" }, plan_id: "sha256:abc" } };
    expect(await t.startProjectWikiApply(apply, (event) => received.push(event))).toBe("task-3");
    const [command, args] = invoke.mock.calls[0]!;
    expect(command).toBe("start_project_wiki_apply");
    expect(args.req).toEqual(apply);
    expect(args.onEvent).toBeInstanceOf(FakeChannel);
    args.onEvent.onmessage({ event: "cancelled" });
    expect(received).toEqual([{ event: "cancelled" }]);
  });

  it("calls project_wiki_import with the project id and the tagged input under req", async () => {
    const reply = { project_id: "p1", action: "scan", folder: null, paths: ["README.md"], truncated: false, batch_limit: 24, needs_selection: false };
    invoke.mockResolvedValue(reply);
    const t = createTauriTransport();
    const scan = { project_id: "p1", input: { action: "scan" as const, folder: null } };
    const apply = {
      project_id: "p1",
      input: { action: "apply" as const, folder: "docs", paths: ["docs/a.md"], draft: null, plan_id: "sha256:abc", approved: true },
    };
    expect(await t.projectWikiImport(scan)).toEqual(reply);
    await t.projectWikiImport(apply);
    expect(invoke.mock.calls).toEqual([
      ["project_wiki_import", { req: scan }],
      ["project_wiki_import", { req: apply }],
    ]);
    invoke.mockRejectedValue({ code: "OAH_WIKI_IMPORT_INVALID", message: "no", hint: null });
    await expect(t.projectWikiImport(scan)).rejects.toEqual({ code: "OAH_WIKI_IMPORT_INVALID", message: "no", hint: null });
  });

  it("asks project_wiki_import for options and starts start_project_wiki_import on the standard task channel", async () => {
    const t = createTauriTransport();
    const options = { project_id: "p1", action: "options", agents: [{ id: "claude", name: "Claude Code" }], jev: "ready" };
    invoke.mockResolvedValue(options);
    const ask = { project_id: "p1", input: { action: "options" as const } };
    expect(await t.projectWikiImport(ask)).toEqual(options);
    expect(invoke.mock.calls).toEqual([["project_wiki_import", { req: ask }]]);
    invoke.mockReset();
    invoke.mockResolvedValue("task-9");
    const received: unknown[] = [];
    const run = { project_id: "p1", input: { folder: null, paths: ["README.md", "docs/a.md"], agent: "claude" as const, approved: true, jev: "ready" as const } };
    expect(await t.startProjectWikiImport(run, (event) => received.push(event))).toBe("task-9");
    const [command, args] = invoke.mock.calls[0]!;
    expect(command).toBe("start_project_wiki_import");
    expect(args.req).toEqual(run);
    expect(args.onEvent).toBeInstanceOf(FakeChannel);
    args.onEvent.onmessage({ event: "progress", data: { phase: "wiki-read", done: 1, total: 2 } });
    args.onEvent.onmessage({ event: "cancelled" });
    expect(received).toEqual([{ event: "progress", data: { phase: "wiki-read", done: 1, total: 2 } }, { event: "cancelled" }]);
    invoke.mockRejectedValue({ code: "OAH_TASK_BUSY", message: "busy", hint: null });
    await expect(t.startProjectWikiImport(run, () => undefined)).rejects.toEqual({ code: "OAH_TASK_BUSY", message: "busy", hint: null });
  });

  it("calls retry_cli_setup once with an empty req and returns the app information", async () => {
    const info = { version: "1", os: "windows", oah_home: "~/.oah", cli: { state: "missing", path: "p", version: null }, notices: [] };
    invoke.mockResolvedValue(info);
    const t = createTauriTransport();
    expect(await t.retryCliSetup()).toEqual(info);
    expect(invoke.mock.calls).toEqual([["retry_cli_setup", { req: {} }]]);
  });

  it("calls the exact M1-S1 command names with a single req argument", async () => {
    invoke.mockResolvedValue(null);
    const t = createTauriTransport();
    await t.appInfo();
    await t.projectOpenDialog();
    await t.projectCurrent();
    await t.tasksList();
    await t.settingsGet();
    await t.taskCancel("abc");
    await t.settingsSet([{ key: "ui.theme", value: "dark" }]);
    expect(invoke.mock.calls).toEqual([
      ["app_info", { req: {} }],
      ["project_open_dialog", { req: {} }],
      ["project_current", { req: {} }],
      ["tasks_list", { req: {} }],
      ["settings_get", { req: {} }],
      ["task_cancel", { req: { id: "abc" } }],
      ["settings_set", { req: { edits: [{ key: "ui.theme", value: "dark" }] } }],
    ]);
  });

  it("passes a Channel to start_refresh and forwards its messages", async () => {
    invoke.mockResolvedValue("task-1");
    const received: unknown[] = [];
    const id = await createTauriTransport().startRefresh((event) => received.push(event));
    expect(id).toBe("task-1");
    const [command, args] = invoke.mock.calls[0]!;
    expect(command).toBe("start_refresh");
    expect(args.req).toEqual({});
    args.onEvent.onmessage({ event: "cancelled" });
    expect(received).toEqual([{ event: "cancelled" }]);
  });

  it("calls start_review with the spec under req and a Channel, omitting optional fields", async () => {
    invoke.mockResolvedValue("task-9");
    const received: unknown[] = [];
    const id = await createTauriTransport().startReview({ spec: { repo: "example/skills", path: "skills/tidy" } }, (event) => received.push(event));
    expect(id).toBe("task-9");
    const [command, args] = invoke.mock.calls[0]!;
    expect(command).toBe("start_review");
    expect(args.req).toEqual({ spec: { repo: "example/skills", path: "skills/tidy" } });
    expect(args.onEvent).toBeInstanceOf(FakeChannel);
    args.onEvent.onmessage({ event: "cancelled" });
    expect(received).toEqual([{ event: "cancelled" }]);
  });

  it("maps a rejected invoke carrying an ErrorDto and any other rejection to ErrorDto", async () => {
    const t = createTauriTransport();
    invoke.mockRejectedValueOnce({ code: "OAH_TASK_BUSY", message: "busy", hint: "wait" });
    await expect(t.appInfo()).rejects.toEqual({ code: "OAH_TASK_BUSY", message: "busy", hint: "wait" });
    invoke.mockRejectedValueOnce("command not found");
    await expect(t.appInfo()).rejects.toMatchObject({ code: "UI_TRANSPORT_ERROR", message: "command not found" });
  });

  it("calls the M1-S2 agents commands with one req argument and a Channel for the probe", async () => {
    const { default: probeRequest } = await import("../../../../crates/oah-core/tests/dto_samples/agents/probe-request.json");
    invoke.mockResolvedValueOnce([]).mockResolvedValueOnce("task-7");
    const t = createTauriTransport();
    expect(await t.agentsList()).toEqual([]);
    const received: unknown[] = [];
    const req = probeRequest as { agents: ["claude", "codex"]; sign_in: boolean; focus: boolean };
    expect(await t.startAgentsProbe(req, (event) => received.push(event))).toBe("task-7");
    expect(invoke.mock.calls[0]).toEqual(["agents_list", { req: {} }]);
    const [command, args] = invoke.mock.calls[1]!;
    expect(command).toBe("start_agents_probe");
    expect(args.req).toEqual({ agents: ["claude", "codex"], sign_in: true, focus: false });
    expect(args.onEvent).toBeInstanceOf(FakeChannel);
    args.onEvent.onmessage({ event: "done", data: [] });
    expect(received).toEqual([{ event: "done", data: [] }]);
  });

  it("subscribes to agents-changed and unwraps its payload", async () => {
    listen.mockResolvedValue(vi.fn());
    const changes: unknown[] = [];
    await createTauriTransport().onAgentsChanged((change) => changes.push(change));
    expect(listen.mock.calls[0]![0]).toBe("agents-changed");
    listen.mock.calls[0]![1]({ payload: { agents: ["claude", "codex"] } });
    expect(changes).toEqual([{ agents: ["claude", "codex"] }]);
  });

  it("subscribes to the notice and scan-changed events and unwraps payloads", async () => {
    const unlisten = vi.fn();
    listen.mockResolvedValue(unlisten);
    const t = createTauriTransport();
    const notices: unknown[] = [];
    await t.onNotice((n) => notices.push(n));
    await t.onScanChanged(() => undefined);
    expect(listen.mock.calls.map((c) => c[0])).toEqual(["notice", "scan-changed"]);
    listen.mock.calls[0]![1]({ payload: { id: "n1" } });
    expect(notices).toEqual([{ id: "n1" }]);
  });

  it("calls skill_destinations and apply_user_skill under req, and start_skill_discovery with a Channel", async () => {
    invoke.mockResolvedValueOnce([]).mockResolvedValueOnce({ status: "installed", review_id: "rec-1" }).mockResolvedValueOnce("task-9");
    const t = createTauriTransport();
    expect(await t.skillDestinations({ review_id: "rec-1" })).toEqual([]);
    const apply = { engine: "claude" as const, review_id: "rec-1", expected_review_id: null, acknowledge_warnings: false };
    expect(await t.applyUserSkill(apply)).toEqual({ status: "installed", review_id: "rec-1" });
    const received: unknown[] = [];
    expect(await t.startSkillDiscovery({ repo: "example/skills", ref: "main" }, (event) => received.push(event))).toBe("task-9");
    expect(invoke.mock.calls[0]).toEqual(["skill_destinations", { req: { review_id: "rec-1" } }]);
    expect(invoke.mock.calls[1]).toEqual(["apply_user_skill", { req: apply }]);
    const [command, args] = invoke.mock.calls[2]!;
    expect(command).toBe("start_skill_discovery");
    expect(args.req).toEqual({ repo: "example/skills", ref: "main" });
    expect(args.onEvent).toBeInstanceOf(FakeChannel);
    args.onEvent.onmessage({ event: "cancelled" });
    expect(received).toEqual([{ event: "cancelled" }]);
  });

  it("calls bridge_get with an empty req and bridge_set with exactly enabled and checkout under req", async () => {
    const t = createTauriTransport();
    invoke.mockResolvedValueOnce({ enabled: false, checkout: null });
    expect(await t.bridgeGet()).toEqual({ enabled: false, checkout: null });
    invoke.mockResolvedValueOnce({ enabled: true, checkout: "/opt/bridge-on-gemini" });
    const extra = { enabled: true, checkout: "/opt/bridge-on-gemini", note: "not sent" };
    expect(await t.bridgeSet(extra)).toEqual({ enabled: true, checkout: "/opt/bridge-on-gemini" });
    invoke.mockResolvedValueOnce({ enabled: false, checkout: null });
    await t.bridgeSet({ enabled: false, checkout: null });
    expect(invoke.mock.calls).toEqual([
      ["bridge_get", { req: {} }],
      ["bridge_set", { req: { enabled: true, checkout: "/opt/bridge-on-gemini" } }],
      ["bridge_set", { req: { enabled: false, checkout: null } }],
    ]);
    invoke.mockRejectedValueOnce({ code: "OAH_BRIDGE_COLLISION", message: "taken", hint: "rename it" });
    await expect(t.bridgeSet({ enabled: true, checkout: "/x" })).rejects.toEqual({ code: "OAH_BRIDGE_COLLISION", message: "taken", hint: "rename it" });
  });

  it("calls cli_path_status and cli_path_install with an empty req and keeps only the contract's state and path", async () => {
    const t = createTauriTransport();
    invoke.mockResolvedValueOnce({ state: "not-installed", path: null, extra: "dropped" });
    expect(await t.cliPathStatus()).toEqual({ state: "not-installed", path: null });
    invoke.mockResolvedValueOnce({ state: "installed", path: "/opt/oah-fixtures/test/.local/bin/oah" });
    expect(await t.cliPathInstall()).toEqual({ state: "installed", path: "/opt/oah-fixtures/test/.local/bin/oah" });
    expect(invoke.mock.calls).toEqual([
      ["cli_path_status", { req: {} }],
      ["cli_path_install", { req: {} }],
    ]);
    for (const state of ["needs-shell-setup", "conflict", "unavailable"]) {
      invoke.mockResolvedValueOnce({ state, path: null });
      expect((await t.cliPathStatus()).state).toBe(state);
    }
    for (const bad of [{ state: "registered", path: null }, { state: "installed", path: 3 }, { state: "installed" }, { state: "installed", path: "" }, null, ["installed"]]) {
      invoke.mockResolvedValueOnce(bad);
      await expect(t.cliPathStatus()).rejects.toMatchObject({ code: "UI_CLI_PATH_REPLY_INVALID" });
    }
    invoke.mockRejectedValueOnce({ code: "OAH_CLI_PATH_CONFLICT", message: "busy", hint: "Try again." });
    await expect(t.cliPathInstall()).rejects.toEqual({ code: "OAH_CLI_PATH_CONFLICT", message: "busy", hint: "Try again." });
  });

  it("calls starter_skills_status with an empty req and install_starter_skills with exactly the engine under req", async () => {
    const t = createTauriTransport();
    const group = (engine: string) => ({ engine, skills: [{ name: "tdd", status: "missing" }, { name: "code-review", status: "occupied" }, { name: "diagnosing-bugs", status: "present" }] });
    invoke.mockResolvedValueOnce([group("claude"), group("codex")]);
    expect(await t.starterSkillsStatus()).toHaveLength(2);
    invoke.mockResolvedValueOnce(group("codex"));
    expect((await t.installStarterSkills({ engine: "codex", extra: "not sent" } as never)).engine).toBe("codex");
    expect(invoke.mock.calls).toEqual([
      ["starter_skills_status", { req: {} }],
      ["install_starter_skills", { req: { engine: "codex" } }],
    ]);
    invoke.mockResolvedValueOnce(group("claude"));
    await expect(t.installStarterSkills({ engine: "codex" })).rejects.toMatchObject({ code: "UI_STARTER_SKILLS_REPLY_INVALID" });
    invoke.mockResolvedValueOnce([{ engine: "claude", skills: [{ name: "tdd", status: "gone" }] }]);
    await expect(t.starterSkillsStatus()).rejects.toMatchObject({ code: "UI_STARTER_SKILLS_REPLY_INVALID" });
  });

  it("calls bridge_setup with exactly the action under req and keeps only a known phase", async () => {
    const t = createTauriTransport();
    invoke.mockResolvedValueOnce({ phase: "needs_chrome_debugging", port: 9222 });
    expect(await t.bridgeSetup({ action: "prepare" })).toEqual({ phase: "needs_chrome_debugging" });
    invoke.mockResolvedValueOnce({ phase: "ready" });
    const extra = { action: "check" as const, account: "not sent" };
    expect(await t.bridgeSetup(extra)).toEqual({ phase: "ready" });
    invoke.mockResolvedValueOnce({ phase: "off" });
    await t.bridgeSetup({ action: "status" });
    expect(invoke.mock.calls).toEqual([
      ["bridge_setup", { req: { action: "prepare" } }],
      ["bridge_setup", { req: { action: "check" } }],
      ["bridge_setup", { req: { action: "status" } }],
    ]);
    invoke.mockResolvedValueOnce({ phase: "signed_in_as_someone" });
    await expect(t.bridgeSetup({ action: "status" })).rejects.toMatchObject({ code: "UI_BRIDGE_SETUP_REPLY_INVALID" });
    await expect(t.bridgeSetup({ action: "install" as never })).rejects.toMatchObject({ code: "UI_BRIDGE_SETUP_REQUEST_INVALID" });
    expect(invoke).toHaveBeenCalledTimes(4);
    invoke.mockRejectedValueOnce({ code: "OAH_BRIDGE_CHROME_UNREACHABLE", message: "Chrome did not answer.", hint: null });
    await expect(t.bridgeSetup({ action: "check" })).rejects.toEqual({ code: "OAH_BRIDGE_CHROME_UNREACHABLE", message: "Chrome did not answer.", hint: null });
  });

  it("calls bridge_setup and keeps the macOS permission and unreachable-endpoint phases", async () => {
    const t = createTauriTransport();
    invoke.mockResolvedValueOnce({ phase: "needs_macos_permission", path: "/fixture/chrome" });
    expect(await t.bridgeSetup({ action: "status" })).toEqual({ phase: "needs_macos_permission" });
    invoke.mockResolvedValueOnce({ phase: "needs_macos_permission", macos_adhoc_signed: true, path: "/fixture/chrome" });
    expect(await t.bridgeSetup({ action: "status" })).toEqual({ phase: "needs_macos_permission", macos_adhoc_signed: true });
    invoke.mockResolvedValueOnce({ phase: "needs_macos_permission", macos_adhoc_signed: false });
    expect(await t.bridgeSetup({ action: "prepare" })).toEqual({ phase: "needs_macos_permission", macos_adhoc_signed: false });
    invoke.mockResolvedValueOnce({ phase: "needs_macos_permission", macos_adhoc_signed: "yes" });
    await expect(t.bridgeSetup({ action: "status" })).rejects.toMatchObject({ code: "UI_BRIDGE_SETUP_REPLY_INVALID" });
    invoke.mockResolvedValueOnce({ phase: "chrome_debugging_unavailable", port: 9222 });
    expect(await t.bridgeSetup({ action: "check" })).toEqual({ phase: "chrome_debugging_unavailable" });
  });

  it("calls bridge_open_macos_settings with only allowlisted panes and calls app_restart with an empty req", async () => {
    const t = createTauriTransport();
    invoke.mockResolvedValue({});
    await t.bridgeOpenMacosSettings({ pane: "full_disk_access", url: "not-sent" } as never);
    await t.bridgeOpenMacosSettings({ pane: "files_and_folders" });
    await t.appRestart();
    expect(invoke.mock.calls).toEqual([
      ["bridge_open_macos_settings", { req: { pane: "full_disk_access" } }],
      ["bridge_open_macos_settings", { req: { pane: "files_and_folders" } }],
      ["app_restart", { req: {} }],
    ]);
    await expect(t.bridgeOpenMacosSettings({ pane: "Privacy_AllFiles" as never })).rejects.toMatchObject({
      code: "UI_BRIDGE_MACOS_SETTINGS_REQUEST_INVALID",
    });
    expect(invoke).toHaveBeenCalledTimes(3);
  });

  it("calls bridge_worker_access with exactly project_id and action under req and keeps only the three fields", async () => {
    const t = createTauriTransport();
    invoke.mockResolvedValueOnce({ root: "/work/app", allowed: false, launcher: null, secret: "not kept" });
    expect(await t.bridgeWorkerAccess({ project_id: "proj-app", action: "status" })).toEqual({ root: "/work/app", allowed: false, launcher: null });
    invoke.mockResolvedValueOnce({ root: "/work/app", allowed: true, launcher: "oah" });
    const extra = { project_id: "proj-app", action: "allow" as const, project_root: "/not/sent" };
    expect(await t.bridgeWorkerAccess(extra)).toEqual({ root: "/work/app", allowed: true, launcher: "oah" });
    invoke.mockResolvedValueOnce({ root: "/work/app", allowed: false, launcher: null });
    await t.bridgeWorkerAccess({ project_id: "proj-app", action: "revoke" });
    expect(invoke.mock.calls).toEqual([
      ["bridge_worker_access", { req: { project_id: "proj-app", action: "status" } }],
      ["bridge_worker_access", { req: { project_id: "proj-app", action: "allow" } }],
      ["bridge_worker_access", { req: { project_id: "proj-app", action: "revoke" } }],
    ]);
    invoke.mockResolvedValueOnce({ root: "/work/app", allowed: "yes", launcher: null });
    await expect(t.bridgeWorkerAccess({ project_id: "proj-app", action: "status" })).rejects.toMatchObject({ code: "UI_BRIDGE_WORKER_ACCESS_REPLY_INVALID" });
    invoke.mockResolvedValueOnce({ root: " ", allowed: true, launcher: null });
    await expect(t.bridgeWorkerAccess({ project_id: "proj-app", action: "status" })).rejects.toMatchObject({ code: "UI_BRIDGE_WORKER_ACCESS_REPLY_INVALID" });
    await expect(t.bridgeWorkerAccess({ project_id: "proj-app", action: "grant" as never })).rejects.toMatchObject({ code: "UI_BRIDGE_WORKER_ACCESS_REQUEST_INVALID" });
    await expect(t.bridgeWorkerAccess({ project_id: "", action: "status" })).rejects.toMatchObject({ code: "UI_BRIDGE_WORKER_ACCESS_REQUEST_INVALID" });
    expect(invoke).toHaveBeenCalledTimes(5);
    invoke.mockRejectedValueOnce({ code: "OAH_BRIDGE_PROJECT_STALE", message: "Not the open project.", hint: null });
    await expect(t.bridgeWorkerAccess({ project_id: "proj-old", action: "allow" })).rejects.toEqual({ code: "OAH_BRIDGE_PROJECT_STALE", message: "Not the open project.", hint: null });
  });

  it("calls github_trending with one req holding the force_refresh boolean", async () => {
    const answer = { status: "live", fetched_at_ms: 1, next_refresh_at_ms: 2, message: null, repositories: [] };
    invoke.mockResolvedValue(answer);
    const t = createTauriTransport();
    expect(await t.githubTrending({ force_refresh: false })).toEqual(answer);
    expect(await t.githubTrending({ force_refresh: true })).toEqual(answer);
    expect(invoke.mock.calls).toEqual([
      ["github_trending", { req: { force_refresh: false } }],
      ["github_trending", { req: { force_refresh: true } }],
    ]);
  });
});

describe("tauri transport: remembered projects and project activity", () => {
  it("lists remembered projects with an empty req and reopens one by its ID alone", async () => {
    const t = createTauriTransport();
    invoke.mockResolvedValue([{ id: "r1", root: "/example/app" }]);
    expect(await t.projectRecent()).toEqual([{ id: "r1", root: "/example/app" }]);
    expect(invoke.mock.calls).toEqual([["project_recent", { req: {} }]]);
    invoke.mockReset();
    invoke.mockResolvedValue({ id: "p1" });
    // Whatever else the caller passes, only the ID goes out: never a folder path.
    await t.projectOpenRecent({ id: "r1", root: "/elsewhere" } as unknown as { id: string });
    expect(invoke.mock.calls).toEqual([["project_open_recent", { req: { id: "r1" } }]]);
    invoke.mockReset();
    invoke.mockResolvedValue([{ id: "r1" }]);
    await expect(t.projectRecent()).rejects.toMatchObject({ code: "UI_REPLY_INVALID" });
  });

  it("sends project_activity with only the fields of its kind, and rejects a reply of another kind or shape", async () => {
    const t = createTauriTransport();
    const snap = { kind: "snapshot", project_id: "p1", state: "ready", reason: null, sessions: [], gates: [{ id: "G1", title: "t", ledger: "l", session_id: null, state: "running", evidence: null }], truncated: false };
    invoke.mockResolvedValue(snap);
    expect(await t.projectActivity({ project_id: "p1", input: { kind: "snapshot" } })).toEqual(snap);
    expect(invoke.mock.calls).toEqual([["project_activity", { req: { project_id: "p1", input: { kind: "snapshot" } } }]]);
    invoke.mockReset();
    const imp = { kind: "impact", project_id: "p1", session_id: "s1", state: "ready", reason: null, checkout: "abc", changed: ["a.ts"], first: [{ from: "a.ts", to: "b.ts", binding: "exec" }], second: [], truncated: false };
    invoke.mockResolvedValue(imp);
    const input = { kind: "impact" as const, session_id: "s1", secondary: true, extra: "x" };
    expect(await t.projectActivity({ project_id: "p1", input })).toEqual(imp);
    expect(invoke.mock.calls).toEqual([["project_activity", { req: { project_id: "p1", input: { kind: "impact", session_id: "s1", secondary: true } } }]]);
    invoke.mockReset();
    invoke.mockResolvedValue(snap);
    await expect(t.projectActivity({ project_id: "p1", input: { kind: "impact", session_id: "s1", secondary: false } })).rejects.toMatchObject({ code: "UI_REPLY_INVALID" });
    invoke.mockResolvedValue({ ...imp, first: [{ from: "a.ts", to: "b.ts", binding: "guess" }] });
    await expect(t.projectActivity({ project_id: "p1", input: { kind: "impact", session_id: "s1", secondary: false } })).rejects.toMatchObject({ code: "UI_REPLY_INVALID" });
    invoke.mockReset();
    invoke.mockResolvedValue(null);
    await t.projectReleaseLease({ project_id: "p1", session_id: "s1", task: "task-1", extra: "x" } as never);
    expect(invoke.mock.calls).toEqual([["project_release_lease", { req: { project_id: "p1", session_id: "s1", task: "task-1" } }]]);
  });

  it("calls Supervisor commands under req and subscribes to supervisor-event and supervisor-changed", async () => {
    const t = createTauriTransport();
    invoke.mockResolvedValue({ state: "stopped", disabled_code: null, disabled_reason: null, auto_start: true, idle_shutdown_secs: 1800, daemon: null, workers: [], recent_alerts: [] });
    await t.supervisorStatus({ project_id: "p1" });
    await t.supervisorEvents({ since_seq: 5, limit: 20 });
    await t.supervisorInspectWorker({ worker_id: "wrk_1", tail_lines: 50 });
    await t.supervisorKillWorker({ worker_id: "wrk_1", force: true, reason: "stop" });
    await t.supervisorAckAlert({ seq: 12 });
    await t.supervisorStart();
    await t.supervisorStop({ force: false, if_idle: true });
    expect(invoke.mock.calls).toEqual([
      ["supervisor_status", { req: { project_id: "p1" } }],
      ["supervisor_events", { req: { since_seq: 5, limit: 20 } }],
      ["supervisor_inspect_worker", { req: { worker_id: "wrk_1", tail_lines: 50 } }],
      ["supervisor_kill_worker", { req: { worker_id: "wrk_1", force: true, reason: "stop" } }],
      ["supervisor_ack_alert", { req: { seq: 12 } }],
      ["supervisor_start", { req: {} }],
      ["supervisor_stop", { req: { force: false, if_idle: true } }],
    ]);

    const unlisten = vi.fn();
    listen.mockResolvedValue(unlisten);
    const seen: unknown[] = [];
    await t.onSupervisorEvent((ev) => seen.push(ev));
    await t.onSupervisorChanged(() => seen.push("changed"));
    expect(listen.mock.calls[0]![0]).toBe("supervisor-event");
    expect(listen.mock.calls[1]![0]).toBe("supervisor-changed");
    listen.mock.calls[0]![1]({ payload: { seq: 1 } });
    listen.mock.calls[1]![1]({ payload: null });
    expect(seen).toEqual([{ seq: 1 }, "changed"]);
  });

  it("calls skill_plugin_meta_list, skill_plugin_meta_set_labels, and skill_plugin_meta_record_usage under req", async () => {
    const t = createTauriTransport();
    invoke.mockResolvedValue({ items: [], palette: ["blue"] });
    await t.skillPluginMetaList();
    const setReq = { key: "skill:v1:abc", kind: "skill" as const, labels: [{ text: "Core", color: "blue" }] };
    invoke.mockResolvedValue({ ...setReq, usage: { count: 0, last_used_at: null } });
    await t.skillPluginMetaSetLabels(setReq);
    const usageReq = { key: "plugin:v1:xyz", kind: "plugin" as const };
    invoke.mockResolvedValue({ ...usageReq, labels: [], usage: { count: 1, last_used_at: "2026-12-18T00:00:00Z" } });
    await t.skillPluginMetaRecordUsage(usageReq);
    expect(invoke.mock.calls).toEqual([
      ["skill_plugin_meta_list", { req: {} }],
      ["skill_plugin_meta_set_labels", { req: setReq }],
      ["skill_plugin_meta_record_usage", { req: usageReq }],
    ]);
  });
});
