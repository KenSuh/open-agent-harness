// 한국어: 플러그인 저장소 링크 흐름 테스트 — 붙여 넣기 → 스킬/플러그인 선택 → 에이전트 클릭 한 번의 저장소 범위 읽기 → 확인된 설치와 오래된 범위 결과 처리 (가짜 전송 계층만 사용, 실제 설치본을 바꾸지 않음).
import { act } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { SkillCandidatesDto } from "../src/contract";
import type { PluginDto, PluginListDto, PluginsDiscoverReq } from "../src/pluginContract";
import { button, click, emit, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleAgents } from "./support/fakeTransport";

afterEach(unmount);

const commit = "89abcdef0123456789abcdef0123456789abcdef";
const listing = (candidates: string[], plugin_agents?: SkillCandidatesDto["plugin_agents"], repo = "dietrichgebert/ponytail"): SkillCandidatesDto => ({
  repo,
  commit,
  candidates,
  unavailable: [],
  incomplete: false,
  limited: false,
  ...(plugin_agents ? { plugin_agents } : {}),
});
const ready = (plugins: PluginDto[]): PluginListDto => ({ status: "ready", message: null, plugins });
const catalogRow: PluginDto = {
  id: "ponytail@ponytail",
  name: "ponytail",
  source: "https://github.com/DietrichGebert/ponytail.git",
  version: "5.3.3",
  scope: "user",
  enabled: null,
  description: null,
  actions: ["install"],
  revision: "cat-1",
};

async function paste(t: ReturnType<typeof createFakeTransport>, value: string, found: SkillCandidatesDto) {
  const input = document.querySelector<HTMLInputElement>('input[type="text"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => document.querySelector<HTMLFormElement>("form.review-form")!.requestSubmit());
  await flush();
  await emit(() => t.emitDiscovery({ event: "done", data: found }));
}

async function open() {
  const t = createFakeTransport();
  t.agents = [sampleAgents.codexSignedOut, sampleAgents.cursorMissing];
  const discovers: PluginsDiscoverReq[] = [];
  t.override.pluginsDiscover = async (req) => {
    discovers.push(req);
    return ready([catalogRow]);
  };
  await mount(<App transport={t} />);
  return { t, discovers };
}

const choice = () => document.querySelector("[data-plugin-choice]");
const agentButton = (id: string) => document.querySelector<HTMLButtonElement>(`[data-plugin-agent="${id}"]`)!;
const scope = () => document.querySelector("[data-scope]");

describe("a repository that is also a plugin", () => {
  it("waits for a choice even with one skill folder, and reviews nothing", async () => {
    const { t } = await open();
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"], ["claude", "codex"]));
    expect(choice()?.textContent).toContain("Open dietrichgebert/ponytail as a plugin");
    expect([...document.querySelectorAll("[data-plugin-agent]")].map((node) => node.getAttribute("data-plugin-agent"))).toEqual(["claude", "codex"]);
    expect(document.querySelector('[data-candidate="skills/a"]')).not.toBeNull();
    expect(t.reviewRequests).toHaveLength(0);
    // The per-folder path stays pinned to the listed commit.
    await click(button("Review this folder"));
    expect(t.reviewRequests).toEqual([{ spec: { repo: "dietrichgebert/ponytail", path: "skills/a", ref: commit } }]);
  });

  it("still reviews the only folder of a skill-only listing at once", async () => {
    const { t } = await open();
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"]));
    expect(choice()).toBeNull();
    expect(t.reviewRequests).toHaveLength(1);
  });

  it("shows useful choices for a manifest-only repository", async () => {
    const { t } = await open();
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing([], ["gemini"]));
    expect(agentButton("gemini")).not.toBeNull();
    expect(document.querySelector('[aria-label="Skill folders found"]')?.textContent).toContain("No skill folders were found");
  });

  it("opens a manifest blob link as the repository listing", async () => {
    const { t } = await open();
    const input = document.querySelector<HTMLInputElement>('input[type="text"]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "https://github.com/dietrichgebert/ponytail/blob/main/.claude-plugin/plugin.json");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => document.querySelector<HTMLFormElement>("form.review-form")!.requestSubmit());
    expect(t.discoveryRequests).toEqual([{ repo: "dietrichgebert/ponytail", ref: "main" }]);
  });

  it("reads once per click, scoped to the agent and exact repository, and installs only after confirming", async () => {
    const { t, discovers } = await open();
    t.override.pluginApply = async () => ({ status: "applied", message: null });
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a", "skills/b"], ["claude", "codex"]));
    expect(discovers).toHaveLength(0);
    await click(agentButton("codex"));
    expect(discovers).toEqual([{ agent: "codex", query: "", repository: "dietrichgebert/ponytail" }]);
    expect(document.querySelector('[data-kind="plugin"]')?.getAttribute("aria-pressed")).toBe("true");
    expect(scope()?.textContent).toContain("Plugin results for dietrichgebert/ponytail in Codex");
    expect(document.activeElement?.closest("[data-scope]")).not.toBeNull();
    expect(document.querySelector(".plugin-scoped .agent-picker")).toBeNull();

    await click(button("Install…"));
    expect(document.querySelector('[aria-label="Confirm plugin action"]')?.textContent).toContain("comes from dietrichgebert/ponytail");
    expect(t.pluginApplyRequests).toEqual([]);
    await click(button("Install"));
    expect(t.pluginApplyRequests).toEqual([{ agent: "codex", id: "ponytail@ponytail", action: "install", revision: "cat-1", repository: "dietrichgebert/ponytail" }]);
    // The re-read after an install is scoped to the same repository.
    expect(discovers.at(-1)).toEqual({ agent: "codex", query: "", repository: "dietrichgebert/ponytail" });
  });

  it("offers Plugin Management, not install, for an exact installed row", async () => {
    const { t } = await open();
    t.override.pluginsDiscover = async () => ready([{ ...catalogRow, installation: "installed", enabled: true, actions: ["install", "update"] }]);
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing([], ["codex"]));
    await click(agentButton("codex"));
    expect(document.querySelector('[data-action="install"]')).toBeNull();
    expect(document.querySelector("[data-already-installed]")).not.toBeNull();
    expect(document.querySelector("[data-scope-guidance]")).toBeNull();
    await click(button("See Codex plugins in Plugin Management"));
    expect(document.querySelector("h1")?.textContent).toBe("Plugin Management");
  });

  it("explains the native route and opens the exact repository when nothing can be installed", async () => {
    const { t } = await open();
    t.override.pluginsDiscover = async () => ready([]);
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"], ["codex"]));
    await click(agentButton("codex"));
    const guidance = document.querySelector("[data-scope-guidance]")!;
    expect(guidance.textContent).toContain("Check the installation instructions for dietrichgebert/ponytail in Codex or on GitHub, then read again.");
    await click(button("Open dietrichgebert/ponytail on GitHub"));
    expect(t.openedRepositories).toEqual(["dietrichgebert/ponytail"]);
  });

  it("names the repository and the agent once each in Korean guidance", async () => {
    Object.defineProperty(window.navigator, "languages", { configurable: true, get: () => ["ko-KR"] });
    try {
      const { t } = await open();
      t.override.pluginsDiscover = async () => ({ ...ready([]), message: "Check this repository in the Codex plugin marketplace." });
      await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"], ["codex"]));
      await click(agentButton("codex"));
      expect(document.querySelector(".plugin-scoped")?.textContent).toContain("이 저장소를 Codex 플러그인 마켓플레이스에서 확인하세요.");
      expect(document.querySelector(".plugin-scoped")?.textContent).not.toContain("Check this repository");
      expect(document.querySelector("[data-scope-guidance] p")?.textContent).toBe("dietrichgebert/ponytail의 설치 안내를 Codex 또는 GitHub에서 확인한 뒤 다시 읽으세요.");
    } finally {
      delete (window.navigator as { languages?: readonly string[] }).languages;
    }
  });

  it("goes back to the skill choices, or to a regular search, from a scoped result", async () => {
    const { t, discovers } = await open();
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a", "skills/b"], ["claude", "codex"]));
    await click(agentButton("codex"));
    await click(button("Back to skill choices"));
    expect(document.querySelector('[data-kind="skill"]')?.getAttribute("aria-pressed")).toBe("true");
    expect(choice()).not.toBeNull();
    expect(document.activeElement).toBe(agentButton("codex"));
    await click(agentButton("codex"));
    await click(button("Regular plugin search"));
    expect(scope()).toBeNull();
    expect(document.querySelector(".plugin-discovery form")).not.toBeNull();
    expect(document.querySelector(".plugin-discovery .agent-picker [aria-pressed=true]")?.getAttribute("data-agent")).toBe("codex");
    expect(discovers.filter((req) => req.repository)).toHaveLength(2);
    expect(discovers.filter((req) => !req.repository)).toHaveLength(0);
  });

  it("drops a slow scoped answer once another agent is clicked or the scope is left", async () => {
    const { t } = await open();
    const answers: Array<{ req: PluginsDiscoverReq; answer: ReturnType<typeof deferred<PluginListDto>> }> = [];
    t.override.pluginsDiscover = (req) => {
      const answer = deferred<PluginListDto>();
      answers.push({ req, answer });
      return answer.promise;
    };
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a", "skills/b"], ["claude", "codex"]));
    await click(agentButton("codex"));
    await click(button("Back to skill choices"));
    await click(agentButton("claude"));
    expect(answers.map((item) => item.req.agent)).toEqual(["codex", "claude"]);
    // The older Codex answer arrives last and must not replace Claude's scoped result.
    await emit(() => answers[1]!.answer.resolve(ready([{ ...catalogRow, id: "claude-row", name: "claude-row" }])));
    await emit(() => answers[0]!.answer.resolve(ready([{ ...catalogRow, id: "codex-row", name: "codex-row" }])));
    expect(document.querySelector('[data-plugin="claude-row"]')).not.toBeNull();
    expect(document.querySelector('[data-plugin="codex-row"]')).toBeNull();
    expect(scope()?.textContent).toContain("in Claude Code");
  });

  it("binds confirmation, outcome and re-read to the exact repository choice, not just the project", async () => {
    const { t, discovers } = await open();
    const install = deferred<{ status: "applied"; message: null }>();
    t.override.pluginApply = () => install.promise;
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"], ["codex"]));
    await click(agentButton("codex"));
    await click(button("Install…"));
    await click(button("Install"));
    expect(t.pluginApplyRequests).toHaveLength(1);
    const reads = discovers.length;
    // While the first install runs, the person opens another repository in the same project.
    await click(document.querySelector<HTMLButtonElement>('[data-kind="skill"]')!);
    await paste(t, "https://github.com/other/second", listing(["skills/a"], ["codex"], "other/second"));
    await click(agentButton("codex"));
    expect(discovers.at(-1)).toEqual({ agent: "codex", query: "", repository: "other/second" });
    expect(discovers).toHaveLength(reads + 1);
    await emit(() => install.resolve({ status: "applied", message: null }));
    // The first install's answer and re-read never land on the second repository.
    expect(scope()?.textContent).toContain("other/second");
    expect(document.querySelector("[data-outcome]")).toBeNull();
    expect(document.querySelector('[aria-label="Confirm plugin action"]')).toBeNull();
    expect(discovers).toHaveLength(reads + 1);
    expect(discovers.every((req, index) => index < reads || req.repository === "other/second")).toBe(true);
    // Install is available again for the second repository only after its own confirmation.
    await click(button("Install…"));
    expect(document.querySelector('[aria-label="Confirm plugin action"]')?.textContent).toContain("comes from other/second");
    // Reopening the same repository by a new choice drops that confirmation.
    await click(document.querySelector<HTMLButtonElement>('[data-scope-back="skills"]')!);
    await click(agentButton("codex"));
    expect(document.querySelector('[aria-label="Confirm plugin action"]')).toBeNull();
  });

  it("shows loading, not the project-stale notice, for a newly chosen repository", async () => {
    const { t } = await open();
    const pending = deferred<PluginListDto>();
    t.override.pluginsDiscover = () => pending.promise;
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"], ["codex"]));
    await click(agentButton("codex"));
    expect(document.querySelector("[data-scope-stale]")).toBeNull();
    expect(document.querySelector(".plugin-scoped .apply-status")?.textContent).toContain("Reading Codex for dietrichgebert/ponytail");
  });
});
