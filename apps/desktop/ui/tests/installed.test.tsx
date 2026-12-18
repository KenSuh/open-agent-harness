import { afterEach, expect, it } from "vitest";
import { App } from "../src/App";
import type { InstalledSkillDto, ItemMetaDto, RemoveInstalledSkillReq } from "../src/contract";
import { button, click, emit, mount, projectButton, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleAgents, sampleProject } from "./support/fakeTransport";

afterEach(unmount);

it("asks before removing a shared path and keeps a separately installed copy visible", async () => {
  const transport = createFakeTransport();
  const location = "~/.agents/skills/tidy";
  const independent = "~/.config/opencode/skills/tidy";
  const requests: RemoveInstalledSkillReq[] = [];
  let skills: InstalledSkillDto[] = [
    { name: "tidy", engine: "codex", compatible_agents: ["opencode", "antigravity"], scope: "user", location },
    { name: "tidy", engine: "opencode", scope: "user", location: independent },
  ];
  transport.override.skillsInstalled = async () => skills;
  transport.override.inspectInstalledSkill = async (target) => ({
    location: target.location, revision: "shared-preview", agents: ["codex", "opencode", "antigravity"], source: null,
  });
  transport.override.removeInstalledSkill = async (request) => {
    requests.push(request);
    skills = skills.filter((skill) => skill.location !== request.target.location);
    return { archive: "~/.agents/skills/.oah-removed-skills/backup/tidy" };
  };

  await mount(<App transport={transport} />);
  await click(button("Skill Management"));
  await click(button("Manage…"));
  await click(button("Remove…"));
  const confirmation = document.querySelector('[aria-label="Confirm skill removal"]');
  expect(confirmation?.textContent).toContain("Remove this shared skill for all its agents?");
  expect(confirmation?.textContent).toContain("Codex, OpenCode, Antigravity");
  expect(confirmation?.textContent).toContain(location);
  expect(document.activeElement).toBe(button("Cancel"));
  await click(button("Cancel"));
  expect(requests).toEqual([]);

  await click(button("Remove…"));
  await click(button("Remove for all agents"));
  expect(requests).toEqual([{ target: { project: null, location }, revision: "shared-preview", confirm_shared: true }]);
  const rows = document.querySelector(".installed-list");
  expect(rows?.textContent).toContain(independent);
  expect(rows?.textContent).not.toContain(location);
  expect(document.querySelector(".installed")?.textContent).toContain("Recover it from");
});

it("reloads the local inventory and renders skill names as text", async () => {
  const transport = createFakeTransport();
  transport.agents = [sampleAgents.codexSignedOut];
  let skills: InstalledSkillDto[] = [];
  transport.override.skillsInstalled = async () => skills;
  await mount(<App transport={transport} />);
  await click(button("Skill Management"));
  await click(button("Codex 0"));
  expect(document.querySelector("main .empty")?.textContent).toBe("No Codex skills found in your user folders.");

  skills = [{ name: "<img src=x>", engine: "codex", scope: "user", location: "~/.agents/skills/<img src=x>" }];
  await click(button("Refresh inventory"));

  const rows = document.querySelector('ul[aria-label="Installed skills"]');
  expect(rows?.textContent).toContain(skills[0]?.name);
  expect(rows?.textContent).toContain("Codex · User");
  expect(rows?.textContent).toContain(skills[0]?.location);
  expect(rows?.querySelector("img")).toBeNull();
});

it("shows an agent's own skills first and identifies shared skills while keeping All in inventory order", async () => {
  const transport = createFakeTransport({ project: sampleProject });
  transport.agents = [{ ...sampleAgents.codexSignedOut, id: "antigravity", installed: false }];
  const shared = `${sampleProject.root}/.agents/skills/shared`;
  const openUser = "~/.config/opencode/skills/open-skill";
  const openProject = `${sampleProject.root}/.opencode/skills/project-skill`;
  const claudeUser = "~/.claude/skills/claude-skill";
  const gravity = "~/.gemini/config/skills/gravity-skill";
  const allLocations = [shared, openUser, claudeUser, openProject, gravity];
  transport.override.skillsInstalled = async () => [
    { name: "shared", engine: "codex", compatible_agents: ["opencode", "antigravity", "gemini", "copilot", "cursor"], scope: "project", location: shared },
    { name: "open-skill", engine: "opencode", scope: "user", location: openUser },
    { name: "claude-skill", engine: "claude", compatible_agents: ["opencode"], scope: "user", location: claudeUser },
    { name: "project-skill", engine: "opencode", scope: "project", location: openProject },
    { name: "gravity-skill", engine: "antigravity", scope: "user", location: gravity },
  ];
  await mount(<App transport={transport} />);
  await click(button("Skill Management"));

  const filterGroup = document.querySelector('[role="group"][aria-label="Filter installed skills by agent"]');
  const all = button("All 5");
  const open = button("OpenCode 4");
  const listing = () => [...document.querySelectorAll(".installed-list li code")].map((row) => row.textContent);
  expect(filterGroup?.contains(all)).toBe(true);
  expect(all.getAttribute("aria-pressed")).toBe("true");
  expect(listing()).toEqual(allLocations);

  open.focus();
  expect(document.activeElement).toBe(open);
  expect(open.tabIndex).toBe(0);
  await click(open);
  expect(open.getAttribute("aria-pressed")).toBe("true");
  expect(all.getAttribute("aria-pressed")).toBe("false");
  expect(listing()).toEqual([openUser, openProject, shared, claudeUser]);
  expect(document.querySelector(".installed-list")?.textContent).toContain("Shared from Claude Code · User");
  expect(document.querySelector(".installed-list")?.textContent).toContain("Shared from Codex · Project");

  await click(button("Antigravity 2"));
  expect(listing()).toEqual([gravity, shared]);
  await click(all);
  expect(listing()).toEqual(allLocations);
  expect(document.querySelector(".installed-list")?.textContent).not.toContain("Shared from");
});

it("keeps all eight agents as filters in core's order, with or without skills or an installation", async () => {
  const transport = createFakeTransport({ project: sampleProject });
  transport.agents = [
    { ...sampleAgents.codexSignedOut, id: "copilot", installed: true },
    { ...sampleAgents.codexSignedOut, id: "cursor", installed: false },
  ];
  transport.override.skillsInstalled = async () => [
    { name: "gravity-skill", engine: "antigravity", scope: "user", location: "~/.gemini/config/skills/gravity-skill" },
  ];
  await mount(<App transport={transport} />);
  await click(button("Skill Management"));
  const filters = [...document.querySelectorAll(".installed-filters button")].map((node) => node.textContent);
  expect(filters).toEqual(["All 1", "Claude Code 0", "Codex 0", "Gemini CLI 0", "Copilot CLI 0", "OpenCode 0", "Antigravity 1", "Cursor 0", "Grok 0"]);
  await click(button("Cursor 0"));
  expect(document.querySelector("main [role=status].empty")?.textContent)
    .toBe("No Cursor skills found in this project or your user folders.");
  await click(button("Copilot CLI 0"));
  expect(document.querySelector("main [role=status].empty")?.textContent)
    .toBe("No Copilot CLI skills found in this project or your user folders.");
  expect(document.querySelector(".installed-list")).toBeNull();
  await click(button("All 1"));
  expect(document.querySelector(".installed-list")?.textContent).toContain("Antigravity · User");
});

it("shows an inventory failure and retries from the same control", async () => {
  // A project is open, so switching from the title bar keeps this page.
  const transport = createFakeTransport({ project: { ...sampleProject, id: "previous-project", root: "/example/previous" } });
  const pending = deferred<InstalledSkillDto[]>();
  transport.override.skillsInstalled = () => pending.promise;
  await mount(<App transport={transport} />);
  await click(button("Skill Management"));
  transport.override.projectOpenDialog = async () => sampleProject;
  console.log("DBG0", document.querySelector(".project-name")?.textContent, JSON.stringify(sampleProject.config));
  expect(button("Refresh inventory").disabled).toBe(true);

  await emit(() => pending.reject({ code: "OAH_FILE_IO", message: "Skill folder unavailable.", hint: null }));
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("OAH_FILE_IO");
  expect(document.querySelector("main .empty")).toBeNull();

  transport.override.skillsInstalled = undefined;
  await click(button("Refresh inventory"));
  expect(document.querySelector('[role="alert"]')).toBeNull();
  expect(document.querySelector("main .empty")).not.toBeNull();
});

it("ignores an older inventory response when the selected project changes", async () => {
  // A project is open, so switching from the title bar keeps this page.
  const transport = createFakeTransport({ project: { ...sampleProject, id: "previous-project", root: "/example/previous" } });
  const pending = deferred<InstalledSkillDto[]>();
  transport.override.skillsInstalled = () => pending.promise;
  await mount(<App transport={transport} />);
  await click(button("Skill Management"));
  transport.override.projectOpenDialog = async () => sampleProject;

  transport.override.skillsInstalled = async () => [
    { name: "chosen-project-skill", engine: "claude", scope: "project", location: `${sampleProject.root}/.claude/skills/chosen-project-skill` },
  ];
  await click(projectButton());
  await emit(() => pending.resolve([{ name: "old-skill", engine: "codex", scope: "user", location: "~/.agents/skills/old-skill" }]));

  const rows = document.querySelector('ul[aria-label="Installed skills"]');
  expect(rows?.textContent).toContain("chosen-project-skill");
  expect(rows?.textContent).toContain("Claude Code · Project");
  expect(rows?.textContent).not.toContain("old-skill");
});

it("displays 1-line summaries, usage meters, segmented usage filters, and custom color labels", async () => {
  const transport = createFakeTransport({ project: sampleProject });
  const now = Date.now();
  const recentIso = new Date(now - 5 * 60_000).toISOString();
  const olderIso = new Date(now - 3 * 3_600_000).toISOString();
  transport.override.skillsInstalled = async () => [
    {
      name: "alpha-unused",
      engine: "claude",
      scope: "project",
      location: `${sampleProject.root}/.claude/skills/alpha-unused`,
      meta_key: "skill:project:claude:alpha-unused",
      summary: "Scans SQL schemas for missing indexes.",
      labels: [],
      usage: { count: 0, last_used_at: null },
    },
    {
      name: "beta-heavy",
      engine: "codex",
      scope: "user",
      location: "~/.agents/skills/beta-heavy",
      meta_key: "skill:user:codex:beta-heavy",
      summary: "Formats and lints Rust workspaces automatically.",
      labels: [{ text: "Core", color: "emerald" }],
      usage: { count: 14, last_used_at: olderIso },
    },
    {
      name: "gamma-recent",
      engine: "codex",
      scope: "user",
      location: "~/.agents/skills/gamma-recent",
      meta_key: "skill:user:codex:gamma-recent",
      summary: "Reviews TypeScript pull requests for strict typing.",
      labels: [{ text: "QA", color: "blue" }],
      usage: { count: 3, last_used_at: recentIso },
    },
  ];
  await mount(<App transport={transport} />);
  await click(button("Skill Management"));

  const skillOrder = () =>
    [...document.querySelectorAll<HTMLElement>(".installed-list > li")].map((el) => el.dataset.skill);

  // Summaries and telemetry badges render cleanly
  expect(document.querySelector('[data-skill="alpha-unused"] .dk-summary')?.textContent).toBe(
    "Scans SQL schemas for missing indexes.",
  );
  expect(document.querySelector('[data-skill="alpha-unused"] .dk-count-badge')?.textContent).toBe("0 calls");
  expect(document.querySelector('[data-skill="alpha-unused"] .dk-last-used')?.textContent).toBe("Never used");
  expect(document.querySelector('[data-skill="beta-heavy"] .dk-count-badge')?.textContent).toBe("14 calls");
  expect(document.querySelector('[data-skill="gamma-recent"] .dk-last-used')?.textContent).toBe("5m ago");
  expect(document.querySelector('[data-skill="beta-heavy"] [role="meter"]')?.getAttribute("aria-valuenow")).toBe("14");

  // Segmented filters: Most used -> Recently used -> Unused (0) -> All
  await click(document.querySelector<HTMLButtonElement>('[data-usage-filter="most-used"]')!);
  expect(skillOrder()).toEqual(["beta-heavy", "gamma-recent", "alpha-unused"]);

  await click(document.querySelector<HTMLButtonElement>('[data-usage-filter="recently-used"]')!);
  expect(skillOrder()).toEqual(["gamma-recent", "beta-heavy"]);

  await click(document.querySelector<HTMLButtonElement>('[data-usage-filter="unused"]')!);
  expect(skillOrder()).toEqual(["alpha-unused"]);

  await click(document.querySelector<HTMLButtonElement>('[data-usage-filter="all"]')!);
  expect(skillOrder()).toEqual(["alpha-unused", "beta-heavy", "gamma-recent"]);

  // Custom color label assignment & filtering
  await click(document.querySelector<HTMLElement>('[data-label-toggle="skill:project:claude:alpha-unused"]')!);
  await click(document.querySelector<HTMLButtonElement>('[data-skill="alpha-unused"] [data-swatch="rose"]')!);
  const input = document.querySelector<HTMLInputElement>('[data-skill="alpha-unused"] .dk-label-form input')!;
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  await emit(() => {
    setter.call(input, "Cleanup");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await emit(() => document.querySelector<HTMLFormElement>('[data-skill="alpha-unused"] .dk-label-form')!.requestSubmit());
  expect(transport.skillPluginMetaLabelRequests).toEqual([
    {
      key: "skill:project:claude:alpha-unused",
      kind: "skill",
      labels: [{ text: "Cleanup", color: "rose" }],
    },
  ]);
  expect(document.querySelector('[data-skill="alpha-unused"] [data-label="Cleanup"]')?.getAttribute("data-color")).toBe("rose");

  // Filter by newly added label chip
  await click(document.querySelector<HTMLButtonElement>('[data-label-filter="cleanup"]')!);
  expect(skillOrder()).toEqual(["alpha-unused"]);

  // Combining incompatible filters shows empty state with Reset filters
  await click(document.querySelector<HTMLButtonElement>('[data-usage-filter="recently-used"]')!);
  expect(document.querySelector(".dk-filtered-empty")?.textContent).toContain("No skills match the selected usage or label filter.");
  await click(button("Reset filters"));
  expect(skillOrder()).toEqual(["alpha-unused", "beta-heavy", "gamma-recent"]);
});

it("keeps labels isolated for duplicate skill names across distinct roots (L3-C1)", async () => {
  const transport = createFakeTransport({ project: sampleProject });
  transport.override.skillsInstalled = async () => [
    {
      name: "lint",
      engine: "codex",
      scope: "user",
      location: "~/.agents/skills/lint",
      meta_key: "skill:v1:aaaa",
      summary: "Shared agents lint.",
      labels: [],
      usage: { count: 0, last_used_at: null },
    },
    {
      name: "lint",
      engine: "codex",
      scope: "user",
      location: "~/.codex/skills/lint",
      meta_key: "skill:v1:bbbb",
      summary: "Codex-only lint.",
      labels: [],
      usage: { count: 0, last_used_at: null },
    },
  ];
  await mount(<App transport={transport} />);
  await click(button("Skill Management"));

  await click(document.querySelector<HTMLElement>('[data-label-toggle="skill:v1:aaaa"]')!);
  const rowA = document.querySelector<HTMLElement>('[data-meta-key="skill:v1:aaaa"]')!;
  const rowB = document.querySelector<HTMLElement>('[data-meta-key="skill:v1:bbbb"]')!;
  const input = rowA.querySelector<HTMLInputElement>(".dk-label-form input")!;
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  await emit(() => {
    setter.call(input, "SharedRoot");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await emit(() => rowA.querySelector<HTMLFormElement>(".dk-label-form")!.requestSubmit());

  expect(transport.skillPluginMetaLabelRequests).toEqual([
    { key: "skill:v1:aaaa", kind: "skill", labels: [{ text: "SharedRoot", color: "blue" }] },
  ]);
  expect(rowA.querySelector('[data-label="SharedRoot"]')).not.toBeNull();
  expect(rowB.querySelector('[data-label="SharedRoot"]')).toBeNull();
});

it("preserves confirmed labels across stale refreshes in both promise resolution orderings (L3-C5)", async () => {
  const baseSkill: InstalledSkillDto = {
    name: "lint",
    engine: "codex",
    scope: "user",
    location: "~/.agents/skills/lint",
    meta_key: "skill:v1:lint-race",
    summary: "Lints code.",
    labels: [{ text: "Initial", color: "slate" }],
    usage: { count: 2, last_used_at: null },
  };
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;

  // Ordering 1: refresh starts -> save starts -> save resolves FIRST -> stale refresh resolves LAST
  {
    const transport = createFakeTransport({ project: sampleProject });
    let readCall = 0;
    const staleRefresh = deferred<InstalledSkillDto[]>();
    const saveFirst = deferred<ItemMetaDto>();
    transport.override.skillsInstalled = () => {
      readCall += 1;
      if (readCall === 1) return Promise.resolve([baseSkill]);
      return staleRefresh.promise;
    };
    let saveCall = 0;
    transport.override.skillPluginMetaSetLabels = (req) => {
      saveCall += 1;
      if (saveCall === 1) return saveFirst.promise;
      return Promise.resolve({ key: req.key, kind: req.kind, labels: [...req.labels], usage: { count: 2, last_used_at: null } });
    };

    await mount(<App transport={transport} />);
    await click(button("Skill Management"));
    await click(document.querySelector<HTMLElement>('[data-label-toggle="skill:v1:lint-race"]')!);

    await click(button("Refresh inventory"));
    const input = document.querySelector<HTMLInputElement>('[data-skill="lint"] .dk-label-form input')!;
    await emit(() => {
      setter.call(input, "Confirmed");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await emit(() => document.querySelector<HTMLFormElement>('[data-skill="lint"] .dk-label-form')!.requestSubmit());

    // Save resolves BEFORE stale refresh
    await emit(() =>
      saveFirst.resolve({
        key: "skill:v1:lint-race",
        kind: "skill",
        labels: [
          { text: "Initial", color: "slate" },
          { text: "Confirmed", color: "blue" },
        ],
        usage: { count: 2, last_used_at: null },
      }),
    );
    // Stale refresh resolves LAST with old labels only
    await emit(() => staleRefresh.resolve([baseSkill]));

    expect(document.querySelector('[data-skill="lint"] [data-label="Confirmed"]')).not.toBeNull();

    // Adding another label must include "Confirmed" rather than submitting the stale list
    const input2 = document.querySelector<HTMLInputElement>('[data-skill="lint"] .dk-label-form input')!;
    await emit(() => {
      setter.call(input2, "Second");
      input2.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await emit(() => document.querySelector<HTMLFormElement>('[data-skill="lint"] .dk-label-form')!.requestSubmit());
    expect(transport.skillPluginMetaLabelRequests[1]?.labels.map((l) => l.text)).toEqual([
      "Initial",
      "Confirmed",
      "Second",
    ]);
    await unmount();
  }

  // Ordering 2: refresh starts -> save starts -> stale refresh resolves FIRST -> save resolves LAST
  {
    const transport = createFakeTransport({ project: sampleProject });
    let readCall = 0;
    const staleRefresh = deferred<InstalledSkillDto[]>();
    const saveLate = deferred<ItemMetaDto>();
    transport.override.skillsInstalled = () => {
      readCall += 1;
      if (readCall === 1) return Promise.resolve([baseSkill]);
      return staleRefresh.promise;
    };
    transport.override.skillPluginMetaSetLabels = () => saveLate.promise;

    await mount(<App transport={transport} />);
    await click(button("Skill Management"));
    await click(document.querySelector<HTMLElement>('[data-label-toggle="skill:v1:lint-race"]')!);

    await click(button("Refresh inventory"));
    const input = document.querySelector<HTMLInputElement>('[data-skill="lint"] .dk-label-form input')!;
    await emit(() => {
      setter.call(input, "LateSave");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await emit(() => document.querySelector<HTMLFormElement>('[data-skill="lint"] .dk-label-form')!.requestSubmit());

    // Stale refresh resolves FIRST
    await emit(() => staleRefresh.resolve([baseSkill]));
    // Save resolves LAST
    await emit(() =>
      saveLate.resolve({
        key: "skill:v1:lint-race",
        kind: "skill",
        labels: [
          { text: "Initial", color: "slate" },
          { text: "LateSave", color: "blue" },
        ],
        usage: { count: 2, last_used_at: null },
      }),
    );

    expect(document.querySelector('[data-skill="lint"] [data-label="LateSave"]')).not.toBeNull();
  }
});

it("keeps draft text when label save fails, surfaces the 8-label limit, and distinguishes unavailable telemetry (L3-C8, L3-C2)", async () => {
  const transport = createFakeTransport({ project: sampleProject });
  const eightLabels = Array.from({ length: 8 }, (_, i) => ({ text: `Tag${i + 1}`, color: "slate" }));
  transport.override.skillsInstalled = async () => [
    {
      name: "readonly-skill",
      engine: "codex",
      scope: "user",
      location: "~/.agents/skills/readonly-skill",
      meta_key: "skill:v1:ro",
      summary: "Test draft retention.",
      labels: [],
      usage: null,
    },
    {
      name: "full-labels-skill",
      engine: "codex",
      scope: "user",
      location: "~/.agents/skills/full-labels-skill",
      meta_key: "skill:v1:full",
      summary: "Has 8 labels already.",
      labels: eightLabels,
      usage: { count: 0, last_used_at: null },
    },
  ];
  transport.override.skillPluginMetaSetLabels = async () => {
    throw { code: "OAH_FS_IO", message: "OAH_HOME is read-only", hint: null };
  };
  await mount(<App transport={transport} />);
  await click(button("Skill Management"));

  // Unavailable telemetry is distinct from 0 calls, exposes NO zero-valued meter, and is excluded from Unused (0)
  const roTelemetry = document.querySelector('[data-skill="readonly-skill"] .dk-telemetry');
  expect(roTelemetry?.getAttribute("data-telemetry")).toBe("unavailable");
  expect(roTelemetry?.querySelector('[role="meter"]')).toBeNull();
  expect(roTelemetry?.querySelector("[aria-valuenow]")).toBeNull();
  expect(roTelemetry?.querySelector(".dk-usage-unavailable")).not.toBeNull();
  expect(document.querySelector('[data-skill="readonly-skill"] .dk-count-badge')?.textContent).toBe("Usage unavailable");

  const fullTelemetry = document.querySelector('[data-skill="full-labels-skill"] .dk-telemetry');
  expect(fullTelemetry?.getAttribute("data-telemetry")).toBe("available");
  expect(fullTelemetry?.querySelector('[role="meter"]')?.getAttribute("aria-valuenow")).toBe("0");
  expect(document.querySelector('[data-skill="full-labels-skill"] .dk-count-badge')?.textContent).toBe("0 calls");
  await click(document.querySelector<HTMLButtonElement>('[data-usage-filter="unused"]')!);
  expect([...document.querySelectorAll<HTMLElement>(".installed-list > li")].map((el) => el.dataset.skill)).toEqual([
    "full-labels-skill",
  ]);
  await click(document.querySelector<HTMLButtonElement>('[data-usage-filter="all"]')!);

  // Failed save preserves draft text
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  await click(document.querySelector<HTMLElement>('[data-label-toggle="skill:v1:ro"]')!);
  const roInput = document.querySelector<HTMLInputElement>('[data-skill="readonly-skill"] .dk-label-form input')!;
  await emit(() => {
    setter.call(roInput, "KeepMyDraft");
    roInput.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await emit(() => document.querySelector<HTMLFormElement>('[data-skill="readonly-skill"] .dk-label-form')!.requestSubmit());
  expect(document.querySelector('[data-skill="readonly-skill"] .error-box')?.textContent).toContain("OAH_HOME is read-only");
  expect(roInput.value).toBe("KeepMyDraft");

  // 8-label limit is surfaced and attempting a 9th label retains draft text
  await click(document.querySelector<HTMLElement>('[data-label-toggle="skill:v1:full"]')!);
  expect(document.querySelector('[data-skill="full-labels-skill"] [data-label-limit]')?.textContent).toContain("8 / 8 labels");
  const fullInput = document.querySelector<HTMLInputElement>('[data-skill="full-labels-skill"] .dk-label-form input')!;
  await emit(() => {
    setter.call(fullInput, "NinthTag");
    fullInput.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await emit(() => document.querySelector<HTMLFormElement>('[data-skill="full-labels-skill"] .dk-label-form')!.requestSubmit());
  expect(document.querySelector('[data-skill="full-labels-skill"] .error-box')?.textContent).toContain("At most 8 labels");
  expect(fullInput.value).toBe("NinthTag");
});

it("defines high-contrast DialKit hover rules that override the global button hover in light and dark themes (L3-C6)", async () => {
  const fsModule = "node:fs";
  const { readFileSync } = (await import(/* @vite-ignore */ fsModule)) as {
    readFileSync(path: string, encoding: "utf8"): string;
  };
  const css = readFileSync("src/styles.css", "utf8");
  for (const selector of [
    'button.dk-seg-btn[aria-pressed="true"]:hover:not(:disabled):not([aria-disabled="true"])',
    'button.dk-filter-pill[aria-pressed="true"]:hover:not(:disabled):not([aria-disabled="true"])',
    'button.dk-label-submit:hover:not(:disabled):not([aria-disabled="true"])',
  ]) {
    const start = css.indexOf(selector);
    expect(start, `missing specific DialKit hover rule for ${selector}`).toBeGreaterThan(-1);
    const block = css.slice(start, css.indexOf("}", start) + 1);
    expect(block).toContain("background: var(--dk-seg-active-hover);");
    expect(block).toContain("color: var(--dk-seg-active-ink);");
  }
  expect(css).toContain("--dk-seg-active-hover: #27272a;");
  expect(css).toContain("--dk-seg-active-hover: #3f3f46;");
});
