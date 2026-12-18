// 한국어: 플러그인 관리·플러그인 찾기 동작 테스트 — 일곱 에이전트 필터, 목록 상태 구분, 확인 후 적용과 다시 읽기, 찾기와 관리 사이 이동 (가짜 전송 계층만 사용, 실제 설치본에 명령을 보내지 않음).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ItemMetaDto } from "../src/contract";
import type { PluginApplyReq, PluginDto, PluginListDto } from "../src/pluginContract";
import { button, click, emit, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleAgents, sampleProject } from "./support/fakeTransport";

afterEach(unmount);

const ponytail: PluginDto = {
  id: "ponytail@ponytail",
  name: "ponytail",
  source: "ponytail (marketplace)",
  version: "5.3.3",
  scope: "user",
  enabled: true,
  description: "Example plugin description.",
  actions: ["disable", "update", "remove"],
  revision: "rev-1",
};

const ready = (plugins: PluginDto[]): PluginListDto => ({ status: "ready", message: null, plugins });

function withAgents() {
  const t = createFakeTransport();
  // Codex is the first installed agent in core's order here, and Cursor is missing.
  t.agents = [sampleAgents.codexSignedOut, sampleAgents.cursorMissing];
  return t;
}

const filterLabels = () => [...document.querySelectorAll(".plugins .agent-picker button")].map((node) => node.textContent);
const pressed = () => document.querySelector(".plugins .agent-picker [aria-pressed=true]")?.getAttribute("data-agent");
const row = (id: string) => document.querySelector<HTMLElement>(`[data-plugin="${id}"]`);

describe("plugin management", () => {
  it("is its own rail entry after skill management and lists the eight agents in core's order", async () => {
    const t = withAgents();
    await mount(<App transport={t} initialPage="explore" />);
    const rail = [...document.querySelectorAll("nav.rail button")].map((node) => node.textContent);
    const skills = rail.indexOf("Find Skills & Plugins");
    expect(rail.slice(skills, skills + 3)).toEqual(["Find Skills & Plugins", "Skill Management", "Plugin Management"]);
    await click(button("Plugin Management"));
    expect(document.querySelector("h1")?.textContent).toBe("Plugin Management");
    expect(document.querySelector('nav.rail [aria-current="page"]')?.getAttribute("data-page")).toBe("plugins");
    expect(filterLabels()).toEqual(["Claude Code", "Codex", "Gemini CLI", "Copilot CLI", "OpenCode", "Antigravity", "Cursor · not installed", "Grok"]);
    expect(pressed()).toBe("codex");
    expect(t.calls).toContain("plugins_installed:codex");
  });

  it("follows the roster when it arrives after the screen opened, until an agent is picked", async () => {
    const t = createFakeTransport();
    const roster = deferred<typeof t.agents>();
    t.override.agentsList = () => roster.promise;
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    expect(pressed()).toBe("claude");
    await emit(() => roster.resolve([sampleAgents.codexSignedOut, sampleAgents.cursorMissing]));
    expect(pressed()).toBe("codex");
    expect(t.calls).toContain("plugins_installed:codex");
  });

  it("shows Ponytail from the Codex inventory with installation, enablement, version, source and scope as text", async () => {
    const t = withAgents();
    t.override.pluginsInstalled = async (req) => (req.agent === "codex" ? ready([ponytail]) : ready([]));
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    const card = row("ponytail@ponytail")!;
    expect(card.textContent).toContain("ponytail");
    const facts = Object.fromEntries(
      [...card.querySelectorAll("dt")].map((dt) => [dt.textContent, dt.nextElementSibling?.textContent]),
    );
    expect(facts).toEqual({
      Installed: "Yes",
      Enabled: "● On",
      Version: "5.3.3",
      Source: "ponytail (marketplace)",
      Scope: "User",
    });
    expect([...card.querySelectorAll("button")].map((node) => node.textContent)).toEqual(["Turn off…", "Update…", "Remove…"]);
  });

  it("tells an empty inventory, an unsupported agent, an unavailable agent and a failed read apart", async () => {
    const t = withAgents();
    const answers: Record<string, PluginListDto | Error> = {
      codex: ready([]),
      claude: { status: "unsupported", message: "No documented plugin list for this agent.", plugins: [] },
      gemini: { status: "unavailable", message: "Gemini CLI is not installed.", plugins: [] },
      copilot: { status: "error", message: "The plugin list could not be parsed.", plugins: [] },
    };
    t.override.pluginsInstalled = async (req) => {
      const answer = answers[req.agent];
      if (answer instanceof Error || answer === undefined) throw { code: "OAH_PLUGIN_READ", message: "Read failed.", hint: null };
      return answer;
    };
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    const state = () => document.querySelector("[data-list-state]");
    expect(state()?.getAttribute("data-list-state")).toBe("empty");
    expect(state()?.textContent).toContain("Codex reports no installed plugins.");

    await click(button("Claude Code"));
    expect(state()?.getAttribute("data-list-state")).toBe("unsupported");
    expect(state()?.textContent).toContain("OAH has no verified way to read Claude Code's plugins.");
    expect(state()?.textContent).toContain("No documented plugin list for this agent.");

    await click(button("Gemini CLI"));
    expect(state()?.getAttribute("data-list-state")).toBe("unavailable");
    expect(state()?.textContent).toContain("Gemini CLI's plugins cannot be read right now.");

    await click(button("Copilot CLI"));
    expect(state()?.getAttribute("data-list-state")).toBe("error");
    expect(state()?.getAttribute("role")).toBe("alert");

    await click(button("OpenCode"));
    expect(document.querySelector('.plugins [role="alert"]')?.textContent).toContain("OAH_PLUGIN_READ");
    answers.opencode = ready([{ ...ponytail, id: "tidy", name: "tidy" }]);
    await click(button("Retry"));
    expect(row("tidy")).not.toBeNull();
  });

  it("asks before an action, sends the row's revision, and re-reads the inventory so the new state shows", async () => {
    const t = withAgents();
    let current = ponytail;
    t.override.pluginsInstalled = async () => ready([current]);
    t.override.pluginApply = async (req) => {
      current = { ...current, enabled: false, actions: ["enable", "update", "remove"], revision: "rev-2" };
      return { status: "applied", message: null };
    };
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    const reads = () => t.calls.filter((call) => call === "plugins_installed:codex").length;
    const before = reads();

    await click(button("Turn off…"));
    const confirm = document.querySelector('[aria-label="Confirm plugin action"]');
    expect(confirm?.textContent).toContain("Turn off ponytail in Codex?");
    expect(document.activeElement).toBe(button("Cancel"));
    await click(button("Cancel"));
    expect(t.pluginApplyRequests).toEqual([]);

    await click(button("Turn off…"));
    await click(button("Turn off"));
    expect(t.pluginApplyRequests).toEqual<PluginApplyReq[]>([{ agent: "codex", id: "ponytail@ponytail", action: "disable", revision: "rev-1" }]);
    expect(reads()).toBe(before + 1);
    expect(document.querySelector('[data-outcome="applied"]')?.textContent).toContain("Codex applied the change.");
    expect(row("ponytail@ponytail")?.querySelector("[data-enabled]")?.textContent).toBe("○ Off");
    expect(document.querySelector("[data-read-at]")?.textContent).toMatch(/^Codex plugin list read at /);
    expect([...row("ponytail@ponytail")!.querySelectorAll("button")].map((node) => node.textContent)).toContain("Turn on…");
  });

  it("shows a refused or failed action in words and still re-reads the inventory", async () => {
    const t = withAgents();
    t.override.pluginsInstalled = async () => ready([ponytail]);
    t.override.pluginApply = async () => ({ status: "unsupported", message: "Codex has no command to remove this plugin." });
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    const reads = () => t.calls.filter((call) => call === "plugins_installed:codex").length;
    const before = reads();
    await click(button("Remove…"));
    await click(button("Remove"));
    expect(document.querySelector('[data-outcome="unsupported"]')?.textContent).toContain(
      "Codex does not support this action through OAH. Nothing was changed.",
    );
    expect(document.querySelector('[data-outcome="unsupported"]')?.textContent).toContain("Codex has no command to remove this plugin.");
    expect(reads()).toBe(before + 1);

    const pending = deferred<never>();
    t.override.pluginApply = () => pending.promise;
    await click(button("Update…"));
    await click(button("Update"));
    expect(button("Applying…").disabled).toBe(true);
    await emit(() => pending.reject({ code: "OAH_PLUGIN_APPLY", message: "The agent exited with an error.", hint: null }));
    const failed = document.querySelector('[data-outcome="failed"]');
    expect(failed?.textContent).toContain("Codex could not be asked to change ponytail.");
    expect(failed?.textContent).toContain("OAH_PLUGIN_APPLY");
    expect(reads()).toBe(before + 2);
  });
});

describe("between discovery and management", () => {
  it("opens plugin discovery for the agent from management, and goes back to that agent's inventory after an install", async () => {
    const t = withAgents();
    const found: PluginDto = { ...ponytail, id: "lint@market", name: "lint", enabled: null, actions: ["install"], revision: "cat-1" };
    t.override.pluginsDiscover = async (req) => (req.agent === "codex" ? ready([found]) : ready([]));
    t.override.pluginApply = async () => ({ status: "applied", message: null });
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    await click(button("Find plugins"));

    expect(document.querySelector("h1")?.textContent).toBe("Find Skills & Plugins");
    expect(document.querySelector('[data-kind="plugin"]')?.getAttribute("aria-pressed")).toBe("true");
    expect(document.querySelector('[data-panel="plugin"]')?.hasAttribute("hidden")).toBe(false);
    expect(document.querySelector('[data-panel="skill"]')?.hasAttribute("hidden")).toBe(true);
    expect(document.querySelector(".plugin-discovery .agent-picker [aria-pressed=true]")?.getAttribute("data-agent")).toBe("codex");
    expect(document.querySelector('[data-capability="search"]')?.textContent).toMatch(/^Not checked yet/);

    await emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    expect(t.calls).toContain("plugins_discover:codex");
    expect(document.querySelector('[data-capability="search"]')?.textContent).toBe("Supported: results come from Codex's own catalog.");
    const result = row("lint@market")!;
    expect(result.textContent).toContain("ponytail (marketplace)");
    expect(result.textContent).not.toContain("Enabled");
    await click(button("Install…"));
    expect(document.querySelector('[aria-label="Confirm plugin action"]')?.textContent).toContain("Install lint for Codex?");
    const consent = document.querySelector('[aria-label="Confirm plugin action"]')!.textContent!;
    expect(consent).toContain("allow Codex to install this plugin from the source and into the scope listed above");
    expect(consent).toContain("may run its code and hooks");
    expect(consent).not.toContain("Nothing else is changed");
    expect(t.pluginApplyRequests).toEqual([]);
    await click(button("Install"));
    expect(t.pluginApplyRequests).toEqual([{ agent: "codex", id: "lint@market", action: "install", revision: "cat-1" }]);

    await click(button("See Codex plugins in Plugin Management"));
    expect(document.querySelector("h1")?.textContent).toBe("Plugin Management");
    expect(pressed()).toBe("codex");
  });

  it("keeps a slower search for one agent when another agent searched in between", async () => {
    const t = withAgents();
    const codex = deferred<PluginListDto>();
    const found: PluginDto = { ...ponytail, id: "lint@market", name: "lint", enabled: null, actions: ["install"], revision: "cat-1" };
    t.override.pluginsDiscover = (req) => (req.agent === "codex" ? codex.promise : Promise.resolve(ready([])));
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugins"));
    const submit = () => document.querySelector<HTMLButtonElement>('.plugin-discovery button[type="submit"]')!;
    const search = () => emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    const pick = (agent: string) => click(document.querySelector<HTMLButtonElement>(`.plugin-discovery [data-agent="${agent}"]`)!);

    expect(document.querySelector(".plugin-discovery")?.getAttribute("data-agent")).toBe("codex");
    await search();
    expect(submit().textContent).toBe("Searching…");
    await pick("claude");
    await search();
    expect(document.querySelector(".plugin-discovery [data-result-count]")?.textContent).toBe("0 results from Claude Code's catalog.");
    await pick("codex");
    expect(submit().textContent).toBe("Searching…");
    expect(submit().disabled).toBe(true);

    await emit(() => codex.resolve(ready([found])));
    expect(submit().textContent).toBe("Search");
    expect(submit().disabled).toBe(false);
    expect(row("lint@market")).not.toBeNull();
    expect(document.querySelector(".plugin-discovery [data-result-count]")?.textContent).toBe("1 results from Codex's catalog.");
    expect(t.calls.filter((call) => call.startsWith("plugins_discover:"))).toEqual(["plugins_discover:codex", "plugins_discover:claude"]);
  });

  it("shows only the latest of two searches for the same agent, whichever answers first", async () => {
    const t = withAgents();
    const answers: Array<ReturnType<typeof deferred<PluginListDto>>> = [];
    t.override.pluginsDiscover = () => {
      const answer = deferred<PluginListDto>();
      answers.push(answer);
      return answer.promise;
    };
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugins"));
    const search = () => emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    const older: PluginDto = { ...ponytail, id: "old@market", name: "old", enabled: null, actions: ["install"] };
    const newer: PluginDto = { ...ponytail, id: "new@market", name: "new", enabled: null, actions: ["install"] };

    await search();
    await search();
    expect(answers).toHaveLength(2);
    await emit(() => answers[1]!.resolve(ready([newer])));
    expect(row("new@market")).not.toBeNull();
    await emit(() => answers[0]!.resolve(ready([older])));
    expect(row("old@market")).toBeNull();
    expect(row("new@market")).not.toBeNull();

    // The other order: the older answer arriving first is not shown as the result, and the search stays in progress.
    await search();
    await search();
    await emit(() => answers[2]!.resolve(ready([older])));
    expect(row("old@market")).toBeNull();
    expect(document.querySelector<HTMLButtonElement>('.plugin-discovery button[type="submit"]')!.textContent).toBe("Searching…");
    await emit(() => answers[3]!.resolve(ready([newer])));
    expect(row("new@market")).not.toBeNull();
    expect(row("old@market")).toBeNull();
  });

  it("returns focus to the action that opened a confirmation when it is canceled", async () => {
    const t = withAgents();
    const found: PluginDto = { ...ponytail, id: "lint@market", name: "lint", enabled: null, actions: ["install"], revision: "cat-1" };
    t.override.pluginsInstalled = async (req) => (req.agent === "codex" ? ready([ponytail]) : ready([]));
    t.override.pluginsDiscover = async () => ready([found]);
    await mount(<App transport={t} initialPage="explore" />);

    await click(button("Plugin Management"));
    await click(row("ponytail@ponytail")!.querySelector<HTMLButtonElement>('[data-action="update"]')!);
    expect(document.activeElement).toBe(button("Cancel"));
    await click(button("Cancel"));
    expect(document.querySelector('[aria-label="Confirm plugin action"]')).toBeNull();
    expect(document.activeElement).toBe(row("ponytail@ponytail")!.querySelector('[data-action="update"]'));

    await click(button("Find plugins"));
    await emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    await click(button("Install…"));
    expect(document.activeElement).toBe(button("Cancel"));
    await click(button("Cancel"));
    expect(document.activeElement).toBe(row("lint@market")!.querySelector('[data-action="install"]'));
    expect(t.pluginApplyRequests).toEqual([]);
  });

  it("offers no action on a row without a revision, and sends a scoped id and its revision exactly as read", async () => {
    const t = withAgents();
    const unrevised: PluginDto = { ...ponytail, id: "bare@market", name: "bare", revision: null };
    const scoped: PluginDto = { ...ponytail, id: "@acme/tools@acme-market", name: "tools", revision: "opaque/rev:7 " };
    t.override.pluginsInstalled = async (req) => (req.agent === "codex" ? ready([unrevised, scoped]) : ready([]));
    t.override.pluginApply = async () => ({ status: "applied", message: null });
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    expect(row("bare@market")!.querySelectorAll("[data-action]")).toHaveLength(0);
    expect(row("bare@market")!.textContent).toContain("Codex gave no revision for this plugin, so OAH offers no changes to it.");
    await click(row("@acme/tools@acme-market")!.querySelector<HTMLButtonElement>('[data-action="disable"]')!);
    await click(document.querySelector<HTMLButtonElement>(".plugin-confirm .tool-save")!);
    expect(t.pluginApplyRequests).toEqual([{ agent: "codex", id: "@acme/tools@acme-market", action: "disable", revision: "opaque/rev:7 " }]);
  });

  it("shows a configured row as configured with installation unknown, never as installed", async () => {
    const t = withAgents();
    const configured: PluginDto = { ...ponytail, id: "passive@opencode", name: "passive", installation: "configured" };
    t.override.pluginsInstalled = async (req) => (req.agent === "opencode" ? ready([configured, ponytail]) : ready([]));
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-agent="opencode"]')!);
    const facts = (id: string) =>
      Object.fromEntries([...row(id)!.querySelectorAll("dt")].map((dt) => [dt.textContent, dt.nextElementSibling?.textContent]));
    expect(facts("passive@opencode").Installed).toBe("Configured; installation not known");
    expect(facts("ponytail@ponytail").Installed).toBe("Yes");
  });

  it("closes an open install confirmation when the search is run again, and keeps a confirmation with its agent", async () => {
    const t = createFakeTransport();
    const roster = deferred<typeof t.agents>();
    t.override.agentsList = () => roster.promise;
    const found: PluginDto = { ...ponytail, id: "lint@market", name: "lint", enabled: null, actions: ["install"], revision: "cat-1" };
    t.override.pluginsDiscover = async () => ready([found]);
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugins"));
    const search = () => emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());

    expect(document.querySelector(".plugin-discovery")?.getAttribute("data-agent")).toBe("claude");
    await search();
    await click(button("Install…"));
    expect(document.querySelector(".plugin-confirm")).not.toBeNull();
    await search();
    expect(document.querySelector(".plugin-confirm")).toBeNull();

    // A confirmation opened under Claude does not follow the screen when the roster moves it to Codex.
    await click(button("Install…"));
    await emit(() => roster.resolve([sampleAgents.codexSignedOut]));
    expect(document.querySelector(".plugin-discovery")?.getAttribute("data-agent")).toBe("codex");
    await search();
    expect(row("lint@market")).not.toBeNull();
    expect(document.querySelector(".plugin-confirm")).toBeNull();
    expect(t.pluginApplyRequests).toEqual([]);
  });

  it("explains a provider that cannot search plugins", async () => {
    const t = withAgents();
    t.override.pluginsDiscover = async () => ({ status: "unsupported", message: "This agent has no plugin catalog.", plugins: [] });
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugins"));
    await click(document.querySelector<HTMLButtonElement>('.plugin-discovery [data-agent="cursor"]')!);
    await emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    expect(document.querySelector('[data-capability="search"]')?.textContent).toBe("Not supported: OAH has no verified way to search it.");
    expect(document.querySelector('.plugin-discovery [data-list-state="unsupported"]')?.textContent).toContain("This agent has no plugin catalog.");
  });

  it("opens skill discovery from skill management", async () => {
    const t = withAgents();
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Skill Management"));
    await click(button("Find skills"));
    expect(document.querySelector("h1")?.textContent).toBe("Find Skills & Plugins");
    expect(document.querySelector('[data-kind="skill"]')?.getAttribute("aria-pressed")).toBe("true");
    expect(document.querySelector('[data-panel="skill"] form')).not.toBeNull();
  });
});

describe("plugin screens follow the open project", () => {
  const secondProject = { ...sampleProject, id: "second-project", root: "/example/second" };
  const found: PluginDto = { ...ponytail, id: "lint@market", name: "lint", enabled: null, actions: ["install"], revision: "cat-1" };
  const confirming = () => document.querySelector('[aria-label="Confirm plugin action"]');

  async function switchProject(t: ReturnType<typeof withAgents>) {
    t.override.projectOpenDialog = async () => secondProject;
    await click(button("Switch Project…"));
  }

  it("reads the inventory again for a newly opened project, drops the old list and clears a pending confirmation", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.agents = [sampleAgents.codexSignedOut, sampleAgents.cursorMissing];
    const second = deferred<PluginListDto>();
    let reads = 0;
    t.override.pluginsInstalled = (req) => {
      reads += 1;
      if (req.agent !== "codex") return Promise.resolve(ready([]));
      return reads === 1 ? Promise.resolve(ready([ponytail])) : second.promise;
    };
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    await click(row("ponytail@ponytail")!.querySelector<HTMLButtonElement>('[data-action="update"]')!);
    expect(confirming()).not.toBeNull();

    await switchProject(t);
    expect(reads).toBe(2);
    expect(confirming()).toBeNull();
    expect(row("ponytail@ponytail")).toBeNull();
    expect(pressed()).toBe("codex");
    await emit(() => second.resolve(ready([{ ...ponytail, id: "other@market", name: "other" }])));
    expect(row("other@market")).not.toBeNull();
    expect(row("ponytail@ponytail")).toBeNull();
    expect(t.pluginApplyRequests).toEqual([]);
  });

  it("never reuses a pending answer or a confirmation from the old project in plugin search", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.agents = [sampleAgents.codexSignedOut, sampleAgents.cursorMissing];
    const late = deferred<PluginListDto>();
    let searches = 0;
    t.override.pluginsDiscover = () => {
      searches += 1;
      return searches === 1 ? Promise.resolve(ready([found])) : searches === 2 ? late.promise : Promise.resolve(ready([]));
    };
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Find Skills & Plugins"));
    await click(button("Plugins"));
    const submit = () => emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    await submit();
    await click(button("Install…"));
    expect(confirming()).not.toBeNull();

    await switchProject(t);
    expect(confirming()).toBeNull();
    expect(row("lint@market")).toBeNull();
    expect(document.querySelector(".plugin-discovery .empty")?.textContent).toContain("Nothing to show yet");
    expect(document.querySelector('.plugin-discovery .agent-picker [aria-pressed=true]')?.getAttribute("data-agent")).toBe("codex");

    // A search started under the second project is dropped when a third project replaces it before it answers.
    await submit();
    expect(searches).toBe(2);
    t.override.projectOpenDialog = async () => ({ ...sampleProject, id: "third-project", root: "/example/third" });
    await click(button("Switch Project…"));
    await emit(() => late.resolve(ready([found])));
    expect(row("lint@market")).toBeNull();
    expect(document.querySelector(".plugin-discovery .empty")?.textContent).toContain("Nothing to show yet");
    expect(t.pluginApplyRequests).toEqual([]);
    // Search stays usable for the new project.
    await submit();
    expect(searches).toBe(3);
  });

  it("drops the answer of an install confirmed under the old project instead of showing it for the new one", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.agents = [sampleAgents.codexSignedOut, sampleAgents.cursorMissing];
    const answer = deferred<{ status: "applied"; message: null }>();
    t.override.pluginsDiscover = async () => ready([found]);
    t.override.pluginApply = () => answer.promise;
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Find Skills & Plugins"));
    await click(button("Plugins"));
    await emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    await click(button("Install…"));
    await click(button("Install"));
    expect(t.pluginApplyRequests).toHaveLength(1);
    await switchProject(t);
    await emit(() => answer.resolve({ status: "applied", message: null }));
    expect(document.querySelector(".plugin-outcome")).toBeNull();
    expect(confirming()).toBeNull();
  });

  it("supports DialKit usage insights, unused filtering, and custom color labels for installed plugins", async () => {
    const t = withAgents();
    const recentIso = new Date(Date.now() - 2 * 60_000).toISOString();
    const activePlugin: PluginDto = {
      ...ponytail,
      id: "active@market",
      name: "active-plugin",
      summary: "Runs live TypeScript diagnostics on save.",
      labels: [{ text: "Prod", color: "cyan" }],
      usage: { count: 9, last_used_at: recentIso },
    };
    const idlePlugin: PluginDto = {
      ...ponytail,
      id: "idle@market",
      name: "idle-plugin",
      summary: "Legacy deployment helper.",
      labels: [],
      usage: { count: 0, last_used_at: null },
    };
    t.override.pluginsInstalled = async (req) => (req.agent === "codex" ? ready([idlePlugin, activePlugin]) : ready([]));
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));

    const order = () => [...document.querySelectorAll<HTMLElement>(".plugins .installed-list > li")].map((el) => el.dataset.plugin);
    expect(order()).toEqual(["idle@market", "active@market"]);
    expect(row("active@market")?.querySelector(".dk-count-badge")?.textContent).toBe("9 calls");
    expect(row("active@market")?.querySelector(".dk-last-used")?.textContent).toBe("2m ago");
    expect(row("idle@market")?.querySelector(".dk-count-badge")?.textContent).toBe("0 calls");

    // Most used sorts activePlugin ahead of idlePlugin
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-usage-filter="most-used"]')!);
    expect(order()).toEqual(["active@market", "idle@market"]);

    // Unused (0) isolates zero-call plugins for cleanup
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-usage-filter="unused"]')!);
    expect(order()).toEqual(["idle@market"]);

    // Label filter isolates labeled plugins
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-usage-filter="all"]')!);
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-label-filter="prod"]')!);
    expect(order()).toEqual(["active@market"]);
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-label-filter="all"]')!);

    // Inline DialKit label editor saves custom label on idle plugin
    await click(document.querySelector<HTMLElement>('[data-label-toggle="plugin:codex:idle@market"]')!);
    await click(row("idle@market")!.querySelector<HTMLButtonElement>('[data-swatch="amber"]')!);
    const input = row("idle@market")!.querySelector<HTMLInputElement>(".dk-label-form input")!;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    await emit(() => {
      setter.call(input, "Retire");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await emit(() => row("idle@market")!.querySelector<HTMLFormElement>(".dk-label-form")!.requestSubmit());
    expect(t.skillPluginMetaLabelRequests).toEqual([
      {
        key: "plugin:codex:idle@market",
        kind: "plugin",
        labels: [{ text: "Retire", color: "amber" }],
      },
    ]);
    expect(row("idle@market")?.querySelector('[data-label="Retire"]')?.getAttribute("data-color")).toBe("amber");
  });

  it("renders unavailable telemetry without a zero meter and excludes OpenCode declarations from Unused (0) (L3-C2)", async () => {
    const t = withAgents();
    const opencodeDecl: PluginDto = {
      id: "configured-0123456789abcdef",
      name: "profile-inline",
      source: "OPENCODE_CONFIG_CONTENT",
      version: null,
      scope: "profile",
      enabled: null,
      description: null,
      actions: [],
      installation: "configured",
      revision: null,
      meta_key: "plugin:v1:opencode-stable",
      summary: "Plugin from OPENCODE_CONFIG_CONTENT",
      labels: [{ text: "Pinned", color: "emerald" }],
      usage: null,
    };
    t.override.pluginsInstalled = async (req) => (req.agent === "opencode" ? ready([opencodeDecl]) : ready([]));
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Plugin Management"));
    await click(document.querySelector<HTMLButtonElement>('.plugins .agent-picker [data-agent="opencode"]')!);

    const item = row("configured-0123456789abcdef")!;
    const telemetry = item.querySelector(".dk-telemetry")!;
    expect(telemetry.getAttribute("data-telemetry")).toBe("unavailable");
    expect(telemetry.querySelector('[role="meter"]')).toBeNull();
    expect(telemetry.querySelector("[aria-valuenow]")).toBeNull();
    expect(telemetry.querySelector(".dk-usage-unavailable")).not.toBeNull();
    expect(item.querySelector(".dk-count-badge")?.textContent).toBe("Usage unavailable");
    expect(item.querySelector(".dk-last-used")?.textContent).toBe("Telemetry unavailable");
    expect(item.querySelector('[data-label="Pinned"]')).not.toBeNull();

    // Unused (0) badge count must be 0 and filtering by Unused (0) must exclude unavailable OpenCode rows
    const unusedBtn = document.querySelector<HTMLButtonElement>('.plugins [data-usage-filter="unused"]')!;
    expect(unusedBtn.querySelector(".dk-seg-count")?.textContent).toBe("0");
    await click(unusedBtn);
    expect(document.querySelectorAll(".plugins .installed-list > li").length).toBe(0);
  });

  it("uses opaque plugin meta_key and preserves saved labels across stale refreshes in both orderings (L3-C1, L3-C5, L3-C8)", async () => {
    const plugin: PluginDto = {
      ...ponytail,
      id: "lint@market:project",
      name: "lint",
      scope: "project",
      meta_key: "plugin:v1:proj-a-lint",
      summary: "Project linter plugin.",
      labels: [{ text: "Base", color: "slate" }],
      usage: { count: 1, last_used_at: null },
    };
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;

    // Ordering 1: read starts -> save starts -> save resolves FIRST -> stale read resolves LAST
    {
      const t = withAgents();
      let reads = 0;
      const staleRead = deferred<PluginListDto>();
      const firstSave = deferred<ItemMetaDto>();
      t.override.pluginsInstalled = (req) => {
        if (req.agent !== "codex") return Promise.resolve(ready([]));
        reads += 1;
        if (reads === 1) return Promise.resolve(ready([plugin]));
        return staleRead.promise;
      };
      let saves = 0;
      t.override.skillPluginMetaSetLabels = (req) => {
        saves += 1;
        if (saves === 1) return firstSave.promise;
        return Promise.resolve({ key: req.key, kind: req.kind, labels: [...req.labels], usage: { count: 1, last_used_at: null } });
      };

      await mount(<App transport={t} initialPage="explore" />);
      await click(button("Plugin Management"));
      await click(document.querySelector<HTMLElement>('[data-label-toggle="plugin:v1:proj-a-lint"]')!);

      await click(button("Read again"));
      const input = row("lint@market:project")!.querySelector<HTMLInputElement>(".dk-label-form input")!;
      await emit(() => {
        setter.call(input, "SavedFirst");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await emit(() => row("lint@market:project")!.querySelector<HTMLFormElement>(".dk-label-form")!.requestSubmit());

      await emit(() =>
        firstSave.resolve({
          key: "plugin:v1:proj-a-lint",
          kind: "plugin",
          labels: [
            { text: "Base", color: "slate" },
            { text: "SavedFirst", color: "blue" },
          ],
          usage: { count: 1, last_used_at: null },
        }),
      );
      await emit(() => staleRead.resolve(ready([plugin])));

      expect(row("lint@market:project")?.querySelector('[data-label="SavedFirst"]')).not.toBeNull();

      // Next save must carry SavedFirst forward and use the opaque meta_key
      const input2 = row("lint@market:project")!.querySelector<HTMLInputElement>(".dk-label-form input")!;
      await emit(() => {
        setter.call(input2, "Second");
        input2.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await emit(() => row("lint@market:project")!.querySelector<HTMLFormElement>(".dk-label-form")!.requestSubmit());
      expect(t.skillPluginMetaLabelRequests[1]).toEqual({
        key: "plugin:v1:proj-a-lint",
        kind: "plugin",
        labels: [
          { text: "Base", color: "slate" },
          { text: "SavedFirst", color: "blue" },
          { text: "Second", color: "blue" },
        ],
      });
      await unmount();
    }

    // Ordering 2: read starts -> save starts -> stale read resolves FIRST -> save resolves LAST
    {
      const t = withAgents();
      let reads = 0;
      const staleRead = deferred<PluginListDto>();
      const lateSave = deferred<ItemMetaDto>();
      t.override.pluginsInstalled = (req) => {
        if (req.agent !== "codex") return Promise.resolve(ready([]));
        reads += 1;
        if (reads === 1) return Promise.resolve(ready([plugin]));
        return staleRead.promise;
      };
      t.override.skillPluginMetaSetLabels = () => lateSave.promise;

      await mount(<App transport={t} initialPage="explore" />);
      await click(button("Plugin Management"));
      await click(document.querySelector<HTMLElement>('[data-label-toggle="plugin:v1:proj-a-lint"]')!);

      await click(button("Read again"));
      const input = row("lint@market:project")!.querySelector<HTMLInputElement>(".dk-label-form input")!;
      await emit(() => {
        setter.call(input, "SavedLast");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await emit(() => row("lint@market:project")!.querySelector<HTMLFormElement>(".dk-label-form")!.requestSubmit());

      await emit(() => staleRead.resolve(ready([plugin])));
      await emit(() =>
        lateSave.resolve({
          key: "plugin:v1:proj-a-lint",
          kind: "plugin",
          labels: [
            { text: "Base", color: "slate" },
            { text: "SavedLast", color: "blue" },
          ],
          usage: { count: 1, last_used_at: null },
        }),
      );
      expect(row("lint@market:project")?.querySelector('[data-label="SavedLast"]')).not.toBeNull();
      await unmount();
    }

    // Failed label save preserves draft text on plugins screen
    {
      const t = withAgents();
      t.override.pluginsInstalled = async (req) => (req.agent === "codex" ? ready([plugin]) : ready([]));
      t.override.skillPluginMetaSetLabels = async () => {
        throw { code: "OAH_FS_IO", message: "disk full", hint: null };
      };
      await mount(<App transport={t} initialPage="explore" />);
      await click(button("Plugin Management"));
      await click(document.querySelector<HTMLElement>('[data-label-toggle="plugin:v1:proj-a-lint"]')!);
      const input = row("lint@market:project")!.querySelector<HTMLInputElement>(".dk-label-form input")!;
      await emit(() => {
        setter.call(input, "RetryMe");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await emit(() => row("lint@market:project")!.querySelector<HTMLFormElement>(".dk-label-form")!.requestSubmit());
      expect(row("lint@market:project")?.querySelector(".error-box")?.textContent).toContain("disk full");
      expect(input.value).toBe("RetryMe");
    }
  });
});
