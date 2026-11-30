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
    const research = button(/Research and build/);
    expect(research.disabled).toBe(true);
    expect(research.textContent).toMatch(/Gemini CLI is not installed/);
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
    await click(button("Balanced"));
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
const geminiHelp = () => document.querySelector<HTMLElement>('[data-help="gemini-sign-in"]');

describe("Gemini sign-in guidance beside the presets", () => {
  it("keeps Research and build usable when Gemini CLI is found and its sign-in is not known, and says how to check", async () => {
    const t = await openWith(foundHere({ gemini: { ...found, sign_in: "unknown" } }));
    const research = preset("research-build");
    expect(research.disabled).toBe(false);
    expect(research.textContent).toBe("Research and build");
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
    expect(research.getAttribute("aria-describedby")).toBe(help?.id);
    expect(preset("balanced").hasAttribute("aria-describedby")).toBe(false);
    // Nothing is blocked: the preset is sent as chosen.
    await click(research);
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

  it("shows no sign-in note when Gemini CLI is signed in, is not installed, or its preset cannot be chosen", async () => {
    await openWith(foundHere({ gemini: { ...found, sign_in: "signed-in" } }));
    expect(preset("research-build").disabled).toBe(false);
    expect(geminiHelp()).toBeNull();
    expect(preset("research-build").hasAttribute("aria-describedby")).toBe(false);
    await unmount();

    // Not installed: core's own reason is on the preset, and a note about signing in would be beside the point.
    await openWith(sampleWorkflow.legacy);
    expect(preset("research-build").disabled).toBe(true);
    expect(preset("research-build").textContent).toBe("Research and build (Gemini CLI is not installed)");
    expect(geminiHelp()).toBeNull();
    await unmount();

    // Found with an unknown sign-in, but core refuses the preset for another reason (a fixture reason): that reason
    // is what is shown, and the preset points at no note.
    await openWith(foundHere({ gemini: { ...found, sign_in: "unknown" } }, "Codex is not installed"));
    expect(preset("research-build").disabled).toBe(true);
    expect(preset("research-build").textContent).toBe("Research and build (Codex is not installed)");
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
