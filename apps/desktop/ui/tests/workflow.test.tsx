// 한국어: 팀 작업 흐름 화면 테스트 — core 공유 샘플로 카드·배너·업그레이드 확인·동기 실패·Sync now·Cursor 제외를 본다 (독립 테스트 전송 계층).
import { act } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { AgentId, AgentOptionDto, ProjectDto, StagesSetDto, WorkflowDto } from "../src/contract";
import { button, click, emit, flush, mount, projectButton, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleProject, sampleWorkflow } from "./support/fakeTransport";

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
  it("labels the preset's planning choice as applied later and the cards as the current assignments", async () => {
    await openPage();
    const label = document.querySelector('[data-preset-card="research-build"] label')?.textContent;
    expect(label).toContain("Planning agent for this preset (used when you apply)");
    const heading = Array.from(document.querySelectorAll("h2")).find((h) => h.textContent === "Current stage assignments");
    expect(heading?.nextElementSibling?.className).toBe("section-cards");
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
    expect(card("docs").querySelector("h2")?.textContent).toBe("Write Docs");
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
    expect(document.querySelector('[aria-label="Presets"]')).toBeNull();
    await emit(() => oldProjectRead.resolve(sampleProject));
    expect(document.querySelector(".project-name")?.textContent).toBe("second");
    const page = withDocs(sampleWorkflow.legacy, "Second project docs");
    await emit(() => newWorkflow.resolve(page));
    expect(card("docs").textContent).toContain("Second project docs");
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(t.workflowRequests).toHaveLength(1);

    await click(button("Sync now"));
    await click(button("Preview Balanced"));
    await click(button("Apply Balanced"));
    await choose("review", "codex");
    expect(t.workflowRequests.slice(1)).toEqual([
      { project_id: secondProject.id, input: {} },
      { project_id: secondProject.id, input: { preset: "balanced" } },
      { project_id: secondProject.id, input: { stages: [{ section: "review", agent: "codex" }] } },
    ]);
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
    expect(card("docs").querySelector("h2")?.textContent).toBe("Write Docs");
    page = withDocs(sampleWorkflow.legacy, "Publish Docs");
    await click(projectButton());
    expect(card("docs").querySelector("h2")?.textContent).toBe("Publish Docs");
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
const planner = () => document.querySelector<HTMLSelectElement>('[data-preset-card="research-build"] select')!;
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
    expect(planner().value).toBe("gemini");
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
    expect(planner().value).toBe("claude");
    expect(geminiHelp()).toBeNull();
    await unmount();

    // Found with an unknown sign-in but another agent chosen to plan: the note goes away with the choice.
    await openWith(foundHere({ gemini: { ...found, sign_in: "unknown" } }));
    expect(geminiHelp()).not.toBeNull();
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
    ...sampleWorkflow.legacy,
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
      "Plan & Clarify Claude Code (no change)",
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
    expect(previewRows()[0]).toBe("Plan & Clarify Codex → Gemini CLI");
    expect(previewRows()[1]).toBe("Write Code Claude Code (no change)");
    await click(document.querySelector<HTMLButtonElement>("[data-preset-cancel]")!);
    expect(document.querySelector("[data-preview]")).toBeNull();
    noWrites(t);
  });

  it("lets another installed agent plan when Gemini CLI is absent, through the ordinary stage write", async () => {
    const t = await openPage();
    expect(Array.from(planner().options).map((option) => option.value)).toEqual(["claude", "codex"]);
    await chooseRolePlanner("codex");
    expect(previewRows()[0]).toBe("Plan & Clarify Claude Code → Codex");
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
    expect(planner().value).toBe("");
    await click(preset("research-build"));
    expect(blockers()).toEqual(["Choose a planning agent to continue."]);
    // The plan row does not promise Gemini; the other roles still preview.
    const rows = previewRows();
    expect(rows.some((row) => row!.includes("Not chosen yet") && !row!.includes("→ Gemini"))).toBe(true);
    expect(rows.length).toBeGreaterThan(1);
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
    expect(document.querySelector('[data-preset-card="research-build"] select')).toBeNull();
    expect(geminiHelp()).toBeNull();
    await click(preset("research-build"));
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
    const card = document.querySelector<HTMLElement>('[data-preset-card="research-build"]')!;
    expect(card.querySelector("label")?.textContent).toContain("Planning agent");
    for (const control of Array.from(document.querySelectorAll<HTMLElement>(".role-presets button, .role-presets select"))) {
      expect(control.tabIndex).toBeGreaterThanOrEqual(0);
    }
    expect(preset("balanced").tagName).toBe("BUTTON");
    expect(document.querySelector('section[aria-label="Presets"]')?.querySelector("h2")?.textContent).toBe("Role presets");
  });
});
