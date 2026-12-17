// 한국어: 팀 작업 흐름 화면 테스트 — core 공유 샘플로 두 단계(프로젝트 문답형 설계 인계·기능별 작업 흐름)·카드·배너·업그레이드 확인·동기 실패·Sync now·Cursor 제외를 본다 (독립 테스트 전송 계층).
import { act } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { AgentId, AgentOptionDto, AgentStatusDto, ProjectDto, StagesSetDto, WorkflowDto } from "../src/contract";
import { button, click, emit, flush, mount, projectButton, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleAgents, sampleProject, sampleWorkflow } from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

async function openPage(t = createFakeTransport({ project: sampleProject })) {
  await mount(<App transport={t} />);
  await click(button("Team Workflow"));
  return t;
}

function card(section: string): HTMLElement {
  const found = document.querySelector<HTMLElement>(`[data-section="${section}"]`);
  if (!found) throw new Error(`no card for ${section}`);
  return found;
}

async function choose(section: string, agent: AgentId) {
  const select = card(section).querySelector("select")!;
  await act(async () => {
    select.value = agent;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await flush();
}

const upgradeRequired = { code: "OAH_CONFIG_UPGRADE_REQUIRED", message: "Saving converts the file.", hint: null };
const secondProject = { ...sampleProject, id: "second-project", root: "/example/second" };
const withDocs = (view: WorkflowDto, label: string): WorkflowDto => ({
  ...view,
  sections: [
    ...view.sections,
    { id: "docs", label, agent: "claude", source: "file", independent_of: [], skills: [] },
  ],
});

describe("Team Workflow page (standalone test transport)", () => {
  it("keeps the alternative feature planner inside the Research and build preview, apart from the current assignments", async () => {
    const t = await openPage();
    // The shortcut cards hold no select, so nothing beside the stage cards looks like a second current setting.
    expect(document.querySelector("[data-preset-card] select")).toBeNull();
    const heading = Array.from(document.querySelectorAll("h3")).find((h) => h.textContent === "Current stage assignments");
    expect(heading?.nextElementSibling?.className).toBe("section-cards");
    await click(preset("research-build"));
    expect(document.querySelector("[data-preview] label")?.textContent).toContain("Feature design agent to apply");
    expect(t.workflowRequests).toEqual([]);
  });

  it("shows an empty page without a project and never calls sections_show", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    await click(button("Team Workflow"));
    expect(document.querySelector(".empty")?.textContent).toMatch(/Open a project/);
    expect(t.calls).not.toContain("sections_show");
  });

  it("renders one card per config section, the one banner, and no Cursor option", async () => {
    await openPage();
    const cards = Array.from(document.querySelectorAll("[data-section]")).map((n) => n.getAttribute("data-section"));
    expect(cards).toEqual(sampleWorkflow.legacy.sections.map((s) => s.id));
    const banners = document.querySelectorAll('[aria-label="Workflow status"]');
    expect(banners).toHaveLength(1);
    expect(banners[0]?.getAttribute("data-kind")).toBe("not-signed-in");
    expect(banners[0]?.textContent).toMatch(/codex login/);
    const options = Array.from(card("review").querySelectorAll("option")).map((o) => o.value);
    expect(options).not.toContain("cursor");
    const codex = card("review").querySelector<HTMLOptionElement>('option[value="codex"]')!;
    expect(codex.disabled).toBe(false);
    expect(codex.textContent).toBe("Codex (signed out)");
    expect(card("review").querySelector<HTMLOptionElement>('option[value="gemini"]')!.disabled).toBe(true);
    expect(document.querySelector('[aria-label="Rules"]')?.textContent).toMatch(/Rules: not synced/);
    // Core refuses the fixed preset while Gemini CLI is missing, but the card stays usable with another planner.
    expect(document.querySelectorAll("[data-preset-card]")).toHaveLength(2);
    const research = button(/Preview Research and build/);
    expect(research.disabled).toBe(false);
    await click(research);
    expect(planner().value).toBe("claude");
  });

  it("a legacy save shows the upgrade warning verbatim and retries once with the approval", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.stagesSet = async ({ input }) => {
      if (!input.approve_upgrade) throw upgradeRequired;
      return sampleWorkflow.upgraded;
    };
    await openPage(t);
    await choose("review", "claude");
    const dialog = document.querySelector('[role="dialog"]');
    expect(dialog?.textContent).toContain(sampleWorkflow.legacy.upgrade_warning);
    expect(t.workflowRequests).toEqual([{
      project_id: sampleProject.id,
      input: { stages: [{ section: "review", agent: "claude" }] },
    }]);
    await click(button("Upgrade and save"));
    expect(t.workflowRequests[1]?.input).toEqual({
      stages: [{ section: "review", agent: "claude" }],
      approve_upgrade: sampleWorkflow.legacy.config_sha256,
    });
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(document.body.textContent).toMatch(/Upgraded the settings and saved\./);
    expect(document.querySelector('[aria-label="Rules"]')?.textContent).toMatch(/Rules: in sync/);
  });

  it("cancelling the upgrade sends nothing more", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.stagesSet = async () => {
      throw upgradeRequired;
    };
    await openPage(t);
    await choose("fix", "claude");
    await click(button("Cancel"));
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(t.workflowRequests).toHaveLength(1);
  });

  it("a rules refusal after a saved config keeps the assignment, shows the reason and offers Sync now", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const refused: WorkflowDto = {
      ...sampleWorkflow.upgraded.workflow,
      rules: {
        synced: false,
        drift: [],
        writes: [],
        error: { code: "OAH_RULES_BUDGET", message: "AGENTS.md would exceed 32 KiB.", hint: "Shorten AGENTS.md." },
      },
    };
    const saved: StagesSetDto = {
      ...sampleWorkflow.upgraded,
      upgraded: false,
      synced: false,
      sync_error: refused.rules.error,
      actions: ["rules_sync"],
      workflow: refused,
    };
    t.override.stagesSet = async () => saved;
    await openPage(t);
    await choose("fix", "claude");
    expect(document.body.textContent).toMatch(/Saved, but AGENTS\.md is not synced: OAH_RULES_BUDGET/);
    expect(document.querySelector('[aria-label="Rules"]')?.textContent).toMatch(/OAH_RULES_BUDGET/);
    expect((card("review").querySelector("select") as HTMLSelectElement).value).toBe("claude");
    t.override.sectionsShow = async () => sampleWorkflow.upgraded.workflow;
    await click(button("Sync now"));
    expect(t.calls).toContain("rules_sync");
    expect(document.body.textContent).toMatch(/Rules synced\./);
    expect(document.querySelector('[aria-label="Rules"]')?.textContent).toMatch(/Rules: in sync/);
  });

  it("the independence switch sends the edited list and Advanced shows the real tables and block", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await openPage(t);
    const box = Array.from(card("review").querySelectorAll<HTMLLabelElement>("fieldset label")).find(
      (label) => label.textContent === "Write Code",
    )!;
    const input = box.querySelector("input")!;
    expect(input.checked).toBe(true);
    await click(input);
    expect(t.workflowRequests.at(-1)?.input).toEqual({ independent_of: [{ section: "review", of: [] }] });
    const advanced = document.querySelector<HTMLPreElement>('[aria-label="Config tables"]');
    expect(advanced?.textContent).toBe(sampleWorkflow.upgraded.workflow.advanced.config_tables);
  });

  it("a section added in config needs no UI change", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.sectionsShow = async () => withDocs(sampleWorkflow.legacy, "Write Docs");
    await openPage(t);
    expect(card("docs").querySelector("h3")?.textContent).toBe("Write Docs");
    await choose("docs", "codex");
    expect(t.workflowRequests.at(-1)?.input).toEqual({ stages: [{ section: "docs", agent: "codex" }] });
  });

  it("a project switch discards a pending upgrade and binds the selected project's actions", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const oldProjectRead = deferred<ProjectDto>();
    const newWorkflow = deferred<WorkflowDto>();
    t.override.projectOpenDialog = async () => secondProject;
    t.override.sectionsShow = ({ project_id }) =>
      project_id === secondProject.id ? newWorkflow.promise : Promise.resolve(sampleWorkflow.legacy);
    t.override.stagesSet = async ({ project_id }) => {
      if (project_id === sampleProject.id) throw upgradeRequired;
      return sampleWorkflow.upgraded;
    };
    await openPage(t);
    await choose("review", "claude");
    expect(document.querySelector('[role="dialog"]')).not.toBeNull();

    t.override.projectCurrent = () => oldProjectRead.promise;
    await emit(() => t.emitScan({ scope: "all", keys: [] }));
    await click(projectButton());
    expect(document.querySelector(".project-name")?.textContent).toBe("second");
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(document.querySelector("[data-section]")).toBeNull();
    expect(document.querySelector('[aria-label="Rules"]')).toBeNull();
    expect(document.querySelector('[aria-label="Assignment shortcuts"]')).toBeNull();
    await emit(() => oldProjectRead.resolve(sampleProject));
    expect(document.querySelector(".project-name")?.textContent).toBe("second");
    const page = withDocs(sampleWorkflow.legacy, "Second project docs");
    await emit(() => newWorkflow.resolve(page));
    expect(card("docs").textContent).toContain("Second project docs");
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(t.workflowRequests).toHaveLength(1);

    await click(button("Upgrade settings and sync"));
    await click(button("Preview Default role assignment"));
    await click(button("Apply Default role assignment"));
    await choose("review", "codex");
    expect(t.workflowRequests.slice(1)).toEqual([
      { project_id: secondProject.id, input: { approve_upgrade: page.config_sha256 } },
      { project_id: secondProject.id, input: { preset: "balanced" } },
      { project_id: secondProject.id, input: { stages: [{ section: "review", agent: "codex" }] } },
    ]);
  });

  it("can upgrade a legacy project whose rules already match and updates the project card", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const before = { ...sampleWorkflow.legacy, rules: sampleWorkflow.upgraded.workflow.rules };
    t.override.sectionsShow = async () => before;
    await openPage(t);
    expect(document.querySelector("[data-config]")?.getAttribute("data-config")).toBe("legacy");
    expect(t.workflowRequests).toEqual([]);
    const backup = ".oah/config.toml.v0.4.bak";
    t.override.rulesSync = async () => {
      t.override.projectCurrent = async () => ({ ...sampleProject, config: { state: "current" } });
      t.override.sectionsShow = async () => sampleWorkflow.upgraded.workflow;
      return { synced: true, written: [], error: null, config_backup: backup };
    };

    await click(button("Upgrade settings and sync"));

    expect(t.workflowRequests).toEqual([{ project_id: sampleProject.id, input: { approve_upgrade: before.config_sha256 } }]);
    expect(document.querySelector("[data-config]")?.getAttribute("data-config")).toBe("current");
    expect(document.querySelector(".toast-stack")?.textContent).toContain(backup);
    expect(document.querySelector('[aria-label="Rules"] button')).toBeNull();
  });

  it("shows a backup conflict and leaves the legacy project available for retry", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.rulesSync = async () => {
      throw { code: "OAH_CONFIG_BACKUP_CONFLICT", message: "Another backup already exists.", hint: null };
    };
    await openPage(t);
    await click(button("Upgrade settings and sync"));
    expect(document.querySelector(".workflow-status")?.textContent).toContain("OAH_CONFIG_BACKUP_CONFLICT");
    expect(document.querySelector("[data-config]")?.getAttribute("data-config")).toBe("legacy");
    expect(button("Upgrade settings and sync").disabled).toBe(false);
  });

  it("a project switch ignores the previous workflow read when it resolves last", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const oldWorkflow = deferred<WorkflowDto>();
    t.override.projectOpenDialog = async () => secondProject;
    t.override.sectionsShow = async ({ project_id }) =>
      project_id === sampleProject.id ? oldWorkflow.promise : withDocs(sampleWorkflow.legacy, "Second project docs");
    await openPage(t);
    expect(document.querySelector("[data-section]")).toBeNull();
    await click(projectButton());
    expect(card("docs").textContent).toContain("Second project docs");
    await emit(() => oldWorkflow.resolve(sampleWorkflow.legacy));
    expect(card("docs").textContent).toContain("Second project docs");
  });

  it("refresh or reopen shows config edits with an unchanged project identity and agent roster", async () => {
    const t = createFakeTransport({ project: sampleProject });
    let page = sampleWorkflow.legacy;
    t.override.sectionsShow = async () => page;
    await openPage(t);
    expect(document.querySelector('[data-section="docs"]')).toBeNull();
    page = withDocs(sampleWorkflow.legacy, "Write Docs");
    await click(button(/Refresh/));
    await emit(() => {
      t.emitRefresh({ event: "done", data: { projects: 1, notices: 0 } });
      t.emitScan({ scope: "all", keys: [] });
    });
    expect(card("docs").querySelector("h3")?.textContent).toBe("Write Docs");
    page = withDocs(sampleWorkflow.legacy, "Publish Docs");
    await click(projectButton());
    expect(card("docs").querySelector("h3")?.textContent).toBe("Publish Docs");
  });

  it("a stale upgrade reloads the settings and waits for a fresh explicit approval", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const newWorkflow = deferred<WorkflowDto>();
    const changed = { ...sampleWorkflow.legacy, config_sha256: "a".repeat(64) };
    let fingerprint = sampleWorkflow.legacy.config_sha256;
    t.override.stagesSet = async ({ input }) => {
      if (input.approve_upgrade !== fingerprint) throw upgradeRequired;
      return sampleWorkflow.upgraded;
    };
    await openPage(t);
    await choose("review", "claude");
    expect(document.querySelector('[role="dialog"]')).not.toBeNull();
    fingerprint = changed.config_sha256;
    t.override.sectionsShow = () => newWorkflow.promise;
    await click(button("Upgrade and save"));
    expect(t.workflowRequests[1]?.input.approve_upgrade).toBe(sampleWorkflow.legacy.config_sha256);
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(document.querySelector("[data-section]")).toBeNull();
    await emit(() => newWorkflow.resolve(changed));
    expect(document.querySelector('[role="dialog"]')).not.toBeNull();
    expect(t.workflowRequests).toHaveLength(2);
    await click(button("Upgrade and save"));
    expect(t.workflowRequests[2]?.input.approve_upgrade).toBe(changed.config_sha256);
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(document.querySelector('[aria-label="Rules"]')?.textContent).toMatch(/Rules: in sync/);
  });
});

/** The shared sample as core reports it on a machine where these agents were found. */
function foundHere(agents: Partial<Record<AgentId, Partial<AgentOptionDto>>>, researchBuildRefusal: string | null = null): WorkflowDto {
  return {
    ...sampleWorkflow.legacy,
    agents: sampleWorkflow.legacy.agents.map((agent) => ({ ...agent, ...agents[agent.id] })),
    presets: sampleWorkflow.legacy.presets.map((preset) =>
      preset.id === "research-build" ? { ...preset, disabled_reason: researchBuildRefusal } : preset,
    ),
  };
}

async function openWith(view: WorkflowDto) {
  const t = createFakeTransport({ project: sampleProject });
  t.override.sectionsShow = async () => view;
  return openPage(t);
}

const found = { installed: true, disabled_reason: null } as const;
const preset = (id: string) => document.querySelector<HTMLButtonElement>('[data-preset="' + id + '"]')!;
/** The alternative feature planner: it exists only inside the open Research and build preview. */
const planner = () => document.querySelector<HTMLSelectElement>('[data-preview="research-build"] select')!;
const previewRows = () => Array.from(document.querySelectorAll("[data-preview] [data-stage]")).map((row) => row.textContent);
const blockers = () => Array.from(document.querySelectorAll(".preset-blockers li")).map((row) => row.textContent);
const applyButton = () => document.querySelector<HTMLButtonElement>("[data-preset-apply]")!;
async function chooseRolePlanner(agent: AgentId) {
  await act(async () => {
    planner().value = agent;
    planner().dispatchEvent(new Event("change", { bubbles: true }));
  });
  await flush();
}
const geminiHelp = () => document.querySelector<HTMLElement>('[data-help="gemini-sign-in"]');

describe("Gemini sign-in guidance beside the presets", () => {
  it("offers Gemini CLI as the planner when it is found and its sign-in is not known, and says how to check", async () => {
    const t = await openWith(foundHere({ gemini: { ...found, sign_in: "unknown" } }));
    const research = preset("research-build");
    expect(research.disabled).toBe(false);
    expect(research.textContent).toBe("Preview Research and build");
    await click(research);
    expect(planner().value).toBe("gemini");
    expect(t.workflowRequests).toEqual([]);
    const help = geminiHelp();
    const text = help?.textContent ?? "";
    // What is known and what is not: found, sign-in not confirmed. Nothing here says the person is signed out.
    expect(text).toContain("Gemini CLI is installed, but OAH cannot confirm that it is signed in.");
    expect(text).not.toMatch(/not signed in|signed out|license is missing/i);
    expect(text).toContain("Run gemini in a terminal to check.");
    expect(help?.querySelector("code")?.textContent).toBe("gemini");
    // The Code Assist diagnosis is only for that error, and the project's administrator is who can check access.
    expect(text).toContain("reports a Gemini Code Assist license or permission error");
    expect(text).toContain("ask the administrator of the selected Google Cloud project to check your access to it");
    expect(text).toContain("the Code Assist license and the IAM access");
    expect(text).toContain("Other permission errors can have other causes.");
    // The note is tied to the preset that uses Gemini CLI, and to no other.
    // Collapsed by default so the cards stay short; the summary is reachable by keyboard and holds the full help once.
    expect(help?.tagName).toBe("DETAILS");
    expect((help as HTMLDetailsElement).open).toBe(false);
    expect(help?.querySelector("summary")?.textContent).toBe("Gemini CLI sign-in help");
    expect(document.querySelectorAll('[data-help="gemini-sign-in"]')).toHaveLength(1);
    expect(research.getAttribute("aria-describedby")).toBe(help?.querySelector("summary")?.id);
    expect(preset("balanced").hasAttribute("aria-describedby")).toBe(false);
    // Choosing only previews: nothing is sent until Apply, and Apply uses core's fixed preset.
    await click(research);
    expect(t.workflowRequests).toEqual([]);
    await click(button("Apply Research and build"));
    expect(t.workflowRequests).toEqual([{ project_id: sampleProject.id, input: { preset: "research-build" } }]);
  });

  it("lets Gemini CLI be assigned to a section while its sign-in is not known", async () => {
    const t = await openWith(foundHere({ gemini: { ...found, sign_in: "unknown" } }));
    const option = card("plan").querySelector<HTMLOptionElement>('option[value="gemini"]')!;
    expect(option.disabled).toBe(false);
    expect(option.textContent).toBe("Gemini CLI");
    await choose("plan", "gemini");
    expect(t.workflowRequests).toEqual([{ project_id: sampleProject.id, input: { stages: [{ section: "plan", agent: "gemini" }] } }]);
  });

  it("shows no sign-in note when Gemini CLI is signed in, is not installed, or is not the chosen planner", async () => {
    await openWith(foundHere({ gemini: { ...found, sign_in: "signed-in" } }));
    expect(preset("research-build").disabled).toBe(false);
    expect(geminiHelp()).toBeNull();
    expect(preset("research-build").hasAttribute("aria-describedby")).toBe(false);
    await unmount();

    // Not installed: a note about signing in would be beside the point, and the planner is another agent.
    await openWith(sampleWorkflow.legacy);
    await click(preset("research-build"));
    expect(planner().value).toBe("claude");
    expect(geminiHelp()).toBeNull();
    await unmount();

    // Found with an unknown sign-in but another agent chosen to plan: the note goes away with the choice.
    await openWith(foundHere({ gemini: { ...found, sign_in: "unknown" } }));
    expect(geminiHelp()).not.toBeNull();
    await click(preset("research-build"));
    await chooseRolePlanner("codex");
    expect(geminiHelp()).toBeNull();
    expect(preset("research-build").hasAttribute("aria-describedby")).toBe(false);
  });

  it("names Antigravity in the note only when it is installed and can be assigned", async () => {
    await openWith(foundHere({ gemini: { ...found, sign_in: "unknown" }, antigravity: { ...found, sign_in: "unknown" } }));
    expect(geminiHelp()?.textContent).toMatch(/ Antigravity is installed too and can be assigned to a section below\.$/);
    expect(card("plan").querySelector<HTMLOptionElement>('option[value="antigravity"]')!.disabled).toBe(false);
    await unmount();

    // Installed, but core does not offer it for assignment (a fixture reason): it is not suggested.
    await openWith(foundHere({
      gemini: { ...found, sign_in: "unknown" },
      antigravity: { installed: true, disabled_reason: "Cannot be assigned in this project" },
    }));
    expect(geminiHelp()).not.toBeNull();
    expect(geminiHelp()?.textContent).not.toContain("Antigravity");
    await unmount();

    // Not installed: the note stays about Gemini CLI alone.
    await openWith(foundHere({ gemini: { ...found, sign_in: "unknown" } }));
    expect(geminiHelp()?.textContent).not.toContain("Antigravity");
  });
});

describe("the rules tile before Gemini CLI has a rules file", () => {
  const rulesTile = () => document.querySelector<HTMLElement>('[aria-label="Rules"]')!;
  const geminiRulesHelp = () => document.querySelector<HTMLElement>('[data-rules-help="gemini"]');
  const missing = (path: string) => ({ code: "OAH_RULES_DRIFT", path, message: path + " is missing" });
  const notSynced = (writes: WorkflowDto["rules"]["writes"]): WorkflowDto => ({
    ...sampleWorkflow.upgraded.workflow,
    rules: { synced: false, drift: writes.map((write) => missing(write.path)), writes, error: null },
  });

  it("says that Sync now creates GEMINI.md when core plans to create it, and syncs only on request", async () => {
    const t = await openWith(notSynced([{ path: "GEMINI.md", action: "create" }]));
    expect(rulesTile().textContent).toContain("Rules: not synced");
    expect(rulesTile().textContent).toContain("OAH_RULES_DRIFT: GEMINI.md is missing");
    expect(geminiRulesHelp()?.textContent).toBe("Gemini CLI reads its rules from GEMINI.md. Sync now creates it.");
    expect(t.calls).not.toContain("rules_sync");
    await click(button("Sync now"));
    expect(t.calls.filter((call) => call === "rules_sync")).toHaveLength(1);
    expect(t.workflowRequests).toEqual([{ project_id: sampleProject.id, input: {} }]);
  });

  it("does not say so when the sync would only change an existing GEMINI.md, or does not touch it", async () => {
    await openWith(notSynced([{ path: "GEMINI.md", action: "update" }]));
    expect(rulesTile().textContent).toContain("Rules: not synced");
    expect(geminiRulesHelp()).toBeNull();
    await unmount();

    // The shared sample creates AGENTS.md and CLAUDE.md: GEMINI.md is not part of that sync.
    await openWith(sampleWorkflow.legacy);
    expect(rulesTile().textContent).toContain("Rules: not synced");
    expect(geminiRulesHelp()).toBeNull();
  });
});

describe("role presets: preview first, then apply exactly what was previewed", () => {
  const noWrites = (t: Awaited<ReturnType<typeof openWith>>) => {
    expect(t.calls).not.toContain("stages_set");
    expect(t.calls).not.toContain("preset_apply");
  };

  it("previews Balanced for the default project and applies it through the fixed preset", async () => {
    const t = await openPage();
    expect(document.querySelector("[data-preview]")).toBeNull();
    await click(preset("balanced"));
    expect(preset("balanced").getAttribute("aria-pressed")).toBe("true");
    expect(previewRows()).toEqual([
      "Feature design & packet Claude Code (no change)",
      "Write Code Claude Code (no change)",
      "Code Review Codex (no change)",
      "Fix Issues Codex (no change)",
    ]);
    noWrites(t);
    await click(applyButton());
    expect(t.workflowRequests).toEqual([{ project_id: sampleProject.id, input: { preset: "balanced" } }]);
  });

  it("shows the role changes and keeps Cancel from writing", async () => {
    const t = await openWith({ ...foundHere({ gemini: { ...found, sign_in: "signed-in" } }), sections: sampleWorkflow.legacy.sections.map((s) => (s.id === "plan" ? { ...s, agent: "codex" as const } : s)) });
    await click(preset("research-build"));
    expect(previewRows()[0]).toBe("Feature design & packet Codex → Gemini CLI");
    expect(previewRows()[1]).toBe("Write Code Claude Code (no change)");
    await click(document.querySelector<HTMLButtonElement>("[data-preset-cancel]")!);
    expect(document.querySelector("[data-preview]")).toBeNull();
    noWrites(t);
  });

  it("lets another installed agent plan when Gemini CLI is absent, through the ordinary stage write", async () => {
    const t = await openPage();
    await click(preset("research-build"));
    expect(Array.from(planner().options).map((option) => option.value)).toEqual(["claude", "codex"]);
    await chooseRolePlanner("codex");
    expect(previewRows()[0]).toBe("Feature design & packet Claude Code → Codex");
    expect(blockers()).toEqual([]);
    noWrites(t);
    await click(applyButton());
    expect(t.calls).not.toContain("preset_apply");
    expect(t.workflowRequests).toEqual([
      {
        project_id: sampleProject.id,
        input: {
          stages: [
            { section: "plan", agent: "codex" },
            { section: "build", agent: "claude" },
            { section: "review", agent: "codex" },
            { section: "fix", agent: "codex" },
          ],
        },
      },
    ]);
  });

  it("asks for an explicit planner when the planning agent now is not usable", async () => {
    const view = foundHere({});
    const t = await openWith({ ...view, sections: view.sections.map((s) => (s.id === "plan" ? { ...s, agent: "gemini" as const } : s)) });
    await click(preset("research-build"));
    expect(planner().value).toBe("");
    expect(blockers()).toEqual(["Choose a planning agent to continue."]);
    // The plan row does not promise Gemini; the other roles still preview.
    const rows = previewRows();
    expect(rows.some((row) => row!.includes("Not chosen yet") && !row!.includes("→ Gemini"))).toBe(true);
    const stages = Array.from(document.querySelectorAll("[data-preview] [data-stage]"), (row) => row.getAttribute("data-stage"));
    expect(stages).toEqual(["plan", "build", "review", "fix"]);
    expect(applyButton().disabled).toBe(true);
    await chooseRolePlanner("claude");
    expect(previewRows().some((row) => row!.includes("Not chosen yet"))).toBe(false);
    expect(blockers()).toEqual([]);
    expect(applyButton().disabled).toBe(false);
    noWrites(t);
  });

  it("names every other missing agent once, with what to do, and does not write", async () => {
    const missing = { installed: false, disabled_reason: "Not installed on this machine" } as const;
    const t = await openWith(foundHere({ codex: missing }));
    // Codex is the reviewer and fixer for both presets; only the Research and build planner is a choice.
    await click(preset("research-build"));
    expect(blockers()).toEqual(["Codex is not installed. Install it, then check the agents again on the Agents page."]);
    expect(applyButton().disabled).toBe(true);
    expect(planner().options.length).toBe(1);
    await click(preset("balanced"));
    expect(blockers()).toEqual([]);
    expect(applyButton().disabled).toBe(false);
    noWrites(t);
  });

  it("reports an agent that was never checked, and no planner when none is installed", async () => {
    const unchecked = { installed: null, disabled_reason: "Not checked yet" } as const;
    const gone = { installed: false, disabled_reason: "Not installed on this machine" } as const;
    await openWith(foundHere({ codex: unchecked }));
    await click(preset("research-build"));
    expect(blockers()).toEqual(["Codex has not been checked yet. Check the agents on the Agents page first."]);
    await unmount();
    await openWith(foundHere({ claude: gone, codex: gone }));
    await click(preset("research-build"));
    expect(planner().disabled).toBe(true);
    expect(blockers()).toContain("No installed agent can plan. Install one, then check the agents again on the Agents page.");
  });

  it("shows core's own reason when it refuses a preset as defined", async () => {
    const view = foundHere({}, null);
    const t = await openWith({ ...view, presets: view.presets.map((p) => (p.id === "balanced" ? { ...p, disabled_reason: "Codex is not installed" } : p)) });
    await click(preset("balanced"));
    expect(blockers()).toEqual(["Codex is not installed"]);
    expect(applyButton().disabled).toBe(true);
    noWrites(t);
  });

  it("has no planning selector in a project without a planning section", async () => {
    const view = foundHere({ gemini: { ...found, sign_in: "unknown" } });
    const t = await openWith({
      ...view,
      sections: view.sections.filter((s) => s.id !== "plan"),
      presets: view.presets.map((p) => ({ ...p, stages: p.stages.filter((s) => s.section !== "plan") })),
    });
    expect(geminiHelp()).toBeNull();
    await click(preset("research-build"));
    expect(document.querySelector("[data-preview] select")).toBeNull();
    expect(previewRows()).toHaveLength(3);
    expect(previewRows().join()).not.toContain("Plan");
    await click(applyButton());
    expect(t.workflowRequests).toEqual([{ project_id: sampleProject.id, input: { preset: "research-build" } }]);
  });

  it("keeps the migration confirmation: Cancel writes nothing and a later Apply repeats the same stages", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.stagesSet = async ({ input }) => {
      if (!input.approve_upgrade) throw upgradeRequired;
      return sampleWorkflow.upgraded;
    };
    await openPage(t);
    await click(preset("research-build"));
    await chooseRolePlanner("codex");
    await click(applyButton());
    expect(document.querySelector('[role="dialog"]')).not.toBeNull();
    expect(t.workflowRequests).toHaveLength(1);
    await click(Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')).find((b) => b.textContent === "Cancel")!);
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(t.workflowRequests).toHaveLength(1);
    expect(document.querySelector("[data-preview]")).not.toBeNull();
    await click(applyButton());
    await click(button("Upgrade and save"));
    expect(t.workflowRequests).toHaveLength(3);
    expect(t.workflowRequests[2]?.input).toEqual({ ...t.workflowRequests[0]?.input, approve_upgrade: sampleWorkflow.legacy.config_sha256 });
    expect(document.querySelector("[data-preview]")).toBeNull();
  });

  it("drops a preview when the project changes and writes nothing", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectOpenDialog = async () => secondProject;
    await openPage(t);
    await click(preset("balanced"));
    expect(document.querySelector("[data-preview]")).not.toBeNull();
    await click(projectButton());
    expect(document.querySelector("[data-preview]")).toBeNull();
    expect(document.querySelector('[aria-pressed="true"]')).toBeNull();
    noWrites(t);
  });

  it("is reachable by keyboard: native buttons and a labelled select", async () => {
    await openPage();
    await click(preset("research-build"));
    expect(document.querySelector("[data-preview] label")?.textContent).toContain("Feature design agent to apply");
    for (const control of Array.from(document.querySelectorAll<HTMLElement>(".role-presets button, .role-presets select"))) {
      expect(control.tabIndex).toBeGreaterThanOrEqual(0);
    }
    expect(preset("balanced").tagName).toBe("BUTTON");
    expect(document.querySelector('section[aria-label="Assignment shortcuts"]')?.querySelector("h3")?.textContent).toBe("Assignment shortcuts");
  });
});

/** A roster entry as agents_list reports it, from the shared sample with only the named facts changed. */
function rosterAgent(id: AgentId, name: string, kind: AgentStatusDto["kind"], installed = true): AgentStatusDto {
  return { ...sampleAgents.codexSignedOut, id, name, kind, installed, sign_in: "unknown" };
}

describe("Team Workflow in two levels: project guided design, then the feature workflow", () => {
  const copied: string[] = [];
  const realClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const setClipboard = (value: unknown) => Object.defineProperty(navigator, "clipboard", { value, configurable: true });
  afterEach(() => {
    copied.length = 0;
    if (realClipboard) Object.defineProperty(navigator, "clipboard", realClipboard);
    else delete (navigator as { clipboard?: unknown }).clipboard;
  });
  const designAgent = () => document.querySelector<HTMLSelectElement>("[data-design-agent]")!;
  async function pickDesignAgent(value: string) {
    await act(async () => {
      designAgent().value = value;
      designAgent().dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush();
  }
  const text = (selector: string) => document.querySelector(selector)?.textContent ?? "";
  async function openWithRoster(agents: AgentStatusDto[]) {
    const t = createFakeTransport({ project: sampleProject });
    t.agents = agents;
    await openPage(t);
    return t;
  }

  it("shows the project-wide design first and the feature stages second, with the built-in planning stage named for features", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await openPage(t);
    const levels = Array.from(document.querySelectorAll<HTMLElement>("[data-level]"));
    expect(levels.map((level) => level.dataset.level)).toEqual(["project-design", "feature-workflow"]);
    expect(levels.map((level) => level.querySelector("h2")?.textContent)).toEqual(["1. Project guided design", "2. Feature workflow"]);
    const overview = levels[0]?.querySelector(":scope > p")?.textContent;
    expect(overview).toContain("RBAC/ABAC");
    expect(overview).toContain("one question at a time");
    // The stage cards, the shortcuts and the rules all belong to the feature level.
    for (const selector of ["[data-section]", ".role-presets", '[aria-label="Rules"]']) {
      expect(levels[1]?.querySelector(selector), selector).not.toBeNull();
      expect(levels[0]?.querySelector(selector), selector).toBeNull();
    }
    expect(card("plan").querySelector("h3")?.textContent).toBe("Feature design & packet");
    expect(card("build").querySelector("h3")?.textContent).toBe("Write Code");
    expect(Array.from(document.querySelectorAll("[data-preset-card] h4")).map((h) => h.textContent)).toEqual([
      "Default role assignment",
      "Research and build",
    ]);
    expect(text('[data-preset-card="research-build"]')).toContain("feature design goes to an agent that researches first");
    expect(t.calls).not.toContain("stages_set");
    expect(t.calls).not.toContain("preset_apply");
  });

  it("keeps a custom planning label and the section id as they are", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.sectionsShow = async () => ({
      ...sampleWorkflow.legacy,
      sections: sampleWorkflow.legacy.sections.map((s) => (s.id === "plan" ? { ...s, label: "Discovery" } : s)),
    });
    await openPage(t);
    expect(card("plan").querySelector("h3")?.textContent).toBe("Discovery");
    await choose("plan", "codex");
    expect(t.workflowRequests).toEqual([{ project_id: sampleProject.id, input: { stages: [{ section: "plan", agent: "codex" }] } }]);
  });

  it("offers the whole roster, IDE apps included, and copies provider-neutral requests for a non-Claude IDE agent without writing anything", async () => {
    setClipboard({ writeText: async (value: string) => void copied.push(value) });
    const t = await openWithRoster([
      rosterAgent("claude", "Claude Code", "cli"),
      rosterAgent("codex", "Codex", "cli"),
      rosterAgent("antigravity", "Antigravity", "ide"),
      rosterAgent("copilot", "Copilot CLI", "cli", false),
    ]);
    expect(Array.from(designAgent().options).map((option) => option.textContent)).toEqual([
      "Any agent (general request)",
      "Claude Code · Command-line tool",
      "Codex · Command-line tool",
      "Antigravity · App (IDE)",
      "Copilot CLI (not installed) · Command-line tool",
    ]);
    const before = [...t.calls];
    await pickDesignAgent("antigravity");
    expect(text("[data-design-where]")).toBe("Open the project folder in Antigravity, then paste the request into its agent chat.");
    expect(text("[data-design-skills]")).toContain("Claude Code and Codex only. For Antigravity, add the reviewed skill through its own install path");
    const setup = document.querySelector<HTMLDetailsElement>(".design-setup")!;
    expect(setup.open).toBe(false);
    expect(setup.textContent).toContain("oah design --help");
    expect(setup.querySelector("ul")?.textContent).not.toContain("SKILL.md");

    await click(document.querySelector<HTMLButtonElement>('[data-design-copy="start"]')!);
    const start = copied[0]!;
    expect(start.split("\n")[0]).toBe("Let's design this whole project before any feature work, one question at a time.");
    for (const part of [
      "Run this design as a Grilling interview every time.",
      "Use the installed, reviewed `grilling` skill if you have it.",
      "Grilling method: map the decisions as a design tree",
      "`oah design --help`",
      "Settings → General → Terminal command",
      "Show me one question at a time, even when several decisions are open or the skill groups them into a round",
      "roles and access rules (RBAC/ABAC)",
      "`oah design coverage <project> <design> --next`",
      "Never invent a project or design ID: ask me.",
      "Record approval with `oah design accept` only when I ask for it.",
    ]) {
      expect(start).toContain(part);
    }
    // Nothing about this machine is pasted: no project path, no agent name.
    expect(start).not.toContain(sampleProject.root);
    expect(start).not.toContain("Antigravity");
    expect(text("[data-design-status]")).toBe("Start request copied. Open the project folder in Antigravity, then paste the request into its agent chat.");

    await click(document.querySelector<HTMLButtonElement>('[data-design-copy="resume"]')!);
    const resume = copied[1]!;
    expect(resume).toContain("Run this design as a Grilling interview every time.");
    expect(resume).toContain("Treat the decisions already saved in the design as settled");
    expect(resume).toContain("ask me which one to continue. Never guess an ID.");
    expect(resume).toContain("`oah design show <project> <design>`");
    expect(resume).toContain("`oah design coverage <project> <design> --next`");
    expect(resume).toContain("only when I ask for it");
    expect(text("[data-design-status]")).toMatch(/^Resume request copied\./);
    // Copying started nothing and asked core for nothing.
    expect(t.calls).toEqual(before);
    expect(t.workflowRequests).toEqual([]);
  });

  it("requires Grilling in both requests, copied and previewed, for every agent choice, with the method inline and no way around it", async () => {
    setClipboard({ writeText: async (value: string) => void copied.push(value) });
    await openWithRoster([rosterAgent("claude", "Claude Code", "cli"), rosterAgent("antigravity", "Antigravity", "ide")]);
    const method = [
      "Never skip the interview or go ahead without it.",
      "do not search for the skill or open an unreviewed copy",
      "map the decisions as a design tree",
      "Ask only about decisions whose prerequisites are already settled",
      "give your recommended answer with each question",
      "Look up facts yourself in the project files and local tools instead of asking me",
      "I confirm that we share the same understanding; do not act on it before then.",
      "Show me one question at a time",
      "Whenever an `oah design` command says which design records to read or when to save, follow it.",
    ];
    for (const choice of ["any", "claude", "antigravity"]) {
      await pickDesignAgent(choice);
      copied.length = 0;
      await click(document.querySelector<HTMLButtonElement>('[data-design-copy="start"]')!);
      await click(document.querySelector<HTMLButtonElement>('[data-design-copy="resume"]')!);
      const [start, resume] = copied;
      const shown = [text('[data-design-request="start"]'), text('[data-design-request="resume"]')];
      // The copied text and the visible preview are the same text.
      expect(shown).toEqual([start, resume]);
      for (const request of [start!, resume!]) {
        expect(request, choice).toContain("Run this design as a Grilling interview every time.");
        for (const part of method) expect(request, `${choice}: ${part}`).toContain(part);
        expect(request).not.toMatch(/without an interview skill|if I choose one|if I have not chosen/);
      }
      expect(resume).toContain("rebuild the design tree from them and ask only about what is still open.");
      // External references stay a separate, optional choice.
      expect(start).toContain("Optional external references or other reviewed skills are separate from Grilling");
    }
    // The page says Grilling is always used, and that other references are optional.
    const overview = document.querySelector('[data-level="project-design"] > p')?.textContent ?? "";
    expect(overview).toContain("The agent always runs it as a grilling interview");
    expect(overview).not.toContain("A reviewed external skill is optional");
    expect(text(".design-needs")).toContain("The design always uses the grilling interview.");
    expect(text("[data-design-extras]")).toBe("External skills and references beyond grilling are optional. Review them first with Review external skills.");
  });

  it("tells a non-Claude command-line agent where to paste, and says Explore can install for Codex", async () => {
    await openWithRoster([rosterAgent("codex", "Codex", "cli"), rosterAgent("opencode", "OpenCode", "cli")]);
    await pickDesignAgent("codex");
    expect(text("[data-design-where]")).toBe("Start Codex in a terminal opened at the project folder, then paste the request.");
    expect(text("[data-design-skills]")).toBe("Find Skills & Plugins reviews a skill folder from GitHub and can install it for Codex.");
    await pickDesignAgent("opencode");
    expect(text("[data-design-skills]")).toContain("For OpenCode, add the reviewed skill through its own install path, or point it at the reviewed skill in the project.");
    expect(document.querySelector("[data-design-missing]")).toBeNull();
  });

  it("says when the chosen agent was not found, and still offers the requests", async () => {
    await openWithRoster([rosterAgent("copilot", "Copilot CLI", "cli", false)]);
    await pickDesignAgent("copilot");
    expect(text("[data-design-missing]")).toBe("Copilot CLI was not found on this machine. Install it first, or choose another agent.");
    expect(document.querySelector('[data-design-copy="start"]')).not.toBeNull();
  });

  it("gives a general request before any agent was checked", async () => {
    setClipboard({ writeText: async (value: string) => void copied.push(value) });
    await openWithRoster([]);
    expect(Array.from(designAgent().options).map((option) => option.value)).toEqual(["any"]);
    expect(text("[data-design-where]")).toBe("Open the project folder in the agent you use, then paste the request into its chat.");
    expect(text("[data-design-skills]")).toContain("For another agent, add the reviewed skill through its own install path");
    await click(document.querySelector<HTMLButtonElement>('[data-design-copy="start"]')!);
    expect(copied).toHaveLength(1);
    expect(copied[0]).toContain("`oah design --help`");
    expect(copied[0]).not.toContain("python -m oah");
  });

  it("shows the requests to copy by hand when the clipboard is not available", async () => {
    setClipboard(undefined);
    await openWithRoster([rosterAgent("codex", "Codex", "cli")]);
    const details = document.querySelector<HTMLDetailsElement>(".design-requests")!;
    expect(details.open).toBe(false);
    await click(document.querySelector<HTMLButtonElement>('[data-design-copy="start"]')!);
    expect(text("[data-design-status]")).toBe("Copying is not available here. The requests are shown below: select one and copy it.");
    expect(details.open).toBe(true);
    expect(text('[data-design-request="start"]')).toContain("`oah design --help`");
    expect(text('[data-design-request="resume"]')).toContain("`oah design coverage <project> <design> --next`");

    // A clipboard that refuses is said the same way.
    setClipboard({ writeText: async () => Promise.reject(new Error("denied")) });
    await click(document.querySelector<HTMLButtonElement>('[data-design-copy="resume"]')!);
    expect(text("[data-design-status]")).toMatch(/^Copying is not available here\./);
  });

  it("Review external skills opens the Explore page", async () => {
    const t = await openWithRoster([rosterAgent("antigravity", "Antigravity", "ide")]);
    await pickDesignAgent("antigravity");
    const action = document.querySelector<HTMLButtonElement>("[data-design-explore]")!;
    expect(action.textContent).toBe("Review external skills");
    await click(action);
    expect(document.querySelector("h1")?.textContent).toBe("Find Skills & Plugins");
    expect(document.querySelector('.rail-item[data-page="explore"]')?.getAttribute("aria-current")).toBe("page");
    expect(t.workflowRequests).toEqual([]);
  });

  it("Default role assignment applies the existing balanced mapping only after Apply", async () => {
    const t = await openPage();
    await click(preset("balanced"));
    expect(text("[data-preview] h4")).toBe("What Default role assignment will change");
    expect(t.workflowRequests).toEqual([]);
    await click(applyButton());
    expect(document.querySelector("[data-preview]")).toBeNull();
    expect(t.workflowRequests).toEqual([{ project_id: sampleProject.id, input: { preset: "balanced" } }]);
  });
});
