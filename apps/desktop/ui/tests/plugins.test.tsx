// 한국어: 플러그인 관리·플러그인 찾기 동작 테스트 — 일곱 에이전트 필터, 목록 상태 구분, 확인 후 적용과 다시 읽기, 찾기와 관리 사이 이동 (가짜 전송 계층만 사용, 실제 설치본에 명령을 보내지 않음).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { PluginApplyReq, PluginDto, PluginListDto } from "../src/pluginContract";
import { button, click, emit, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleAgents } from "./support/fakeTransport";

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
  it("is its own rail entry after skill management and lists the seven agents in core's order", async () => {
    const t = withAgents();
    await mount(<App transport={t} />);
    const rail = [...document.querySelectorAll("nav.rail button")].map((node) => node.textContent);
    expect(rail.slice(0, 3)).toEqual(["Find Skills & Plugins", "Skill Management", "Plugin Management"]);
    await click(button("Plugin Management"));
    expect(document.querySelector("h1")?.textContent).toBe("Plugin Management");
    expect(document.querySelector('nav.rail [aria-current="page"]')?.getAttribute("data-page")).toBe("plugins");
    expect(filterLabels()).toEqual(["Claude Code", "Codex", "Gemini CLI", "Copilot CLI", "OpenCode", "Antigravity", "Cursor · not installed"]);
    expect(pressed()).toBe("codex");
    expect(t.calls).toContain("plugins_installed:codex");
  });

  it("follows the roster when it arrives after the screen opened, until an agent is picked", async () => {
    const t = createFakeTransport();
    const roster = deferred<typeof t.agents>();
    t.override.agentsList = () => roster.promise;
    await mount(<App transport={t} />);
    await click(button("Plugin Management"));
    expect(pressed()).toBe("claude");
    await emit(() => roster.resolve([sampleAgents.codexSignedOut, sampleAgents.cursorMissing]));
    expect(pressed()).toBe("codex");
    expect(t.calls).toContain("plugins_installed:codex");
  });

  it("shows Ponytail from the Codex inventory with installation, enablement, version, source and scope as text", async () => {
    const t = withAgents();
    t.override.pluginsInstalled = async (req) => (req.agent === "codex" ? ready([ponytail]) : ready([]));
    await mount(<App transport={t} />);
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
    await mount(<App transport={t} />);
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
    await mount(<App transport={t} />);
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
    await mount(<App transport={t} />);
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
    await mount(<App transport={t} />);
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
    expect(t.pluginApplyRequests).toEqual([]);
    await click(button("Install"));
    expect(t.pluginApplyRequests).toEqual([{ agent: "codex", id: "lint@market", action: "install", revision: "cat-1" }]);

    await click(button("See Codex plugins in Plugin Management"));
    expect(document.querySelector("h1")?.textContent).toBe("Plugin Management");
    expect(pressed()).toBe("codex");
  });

  it("explains a provider that cannot search plugins", async () => {
    const t = withAgents();
    t.override.pluginsDiscover = async () => ({ status: "unsupported", message: "This agent has no plugin catalog.", plugins: [] });
    await mount(<App transport={t} />);
    await click(button("Plugins"));
    await click(document.querySelector<HTMLButtonElement>('.plugin-discovery [data-agent="cursor"]')!);
    await emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    expect(document.querySelector('[data-capability="search"]')?.textContent).toBe("Not supported: OAH has no verified way to search it.");
    expect(document.querySelector('.plugin-discovery [data-list-state="unsupported"]')?.textContent).toContain("This agent has no plugin catalog.");
  });

  it("opens skill discovery from skill management", async () => {
    const t = withAgents();
    await mount(<App transport={t} />);
    await click(button("Skill Management"));
    await click(button("Find skills"));
    expect(document.querySelector("h1")?.textContent).toBe("Find Skills & Plugins");
    expect(document.querySelector('[data-kind="skill"]')?.getAttribute("aria-pressed")).toBe("true");
    expect(document.querySelector('[data-panel="skill"] form')).not.toBeNull();
  });
});
