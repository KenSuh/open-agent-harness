// 한국어: 플러그인 저장소 링크 흐름 테스트 — 붙여 넣기 → 매니페스트 후보를 읽기 전용으로 한 번 확인 → 확인된 선택지만 표시 → 같은 읽기 결과로 열기 → 확인된 설치와 오래된 답 처리 (가짜 전송 계층만 사용, 실제 설치본을 바꾸지 않음).
import { act } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { AgentId, AgentStatusDto, SkillCandidatesDto } from "../src/contract";
import type { PluginDto, PluginListDto, PluginsDiscoverReq } from "../src/pluginContract";
import { button, click, emit, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleAgents, sampleProject } from "./support/fakeTransport";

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
const installedRow: PluginDto = { ...catalogRow, installation: "installed", enabled: true, actions: ["install", "update"] };
/** Agents present on this computer, and Cursor missing, like the owner's machine. */
const installedAgent = (id: AgentId, name: string): AgentStatusDto => ({ ...sampleAgents.codexSignedOut, id, name, installed: true });
const roster = [installedAgent("claude", "Claude Code"), sampleAgents.codexSignedOut, installedAgent("gemini", "Gemini CLI"), sampleAgents.cursorMissing];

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

type Answer = (req: PluginsDiscoverReq) => Promise<PluginListDto>;

/** Every exact-repository read goes through `answer`; by default each agent offers an install of the catalog row. */
async function open(answer: Answer = async () => ready([catalogRow]), project: typeof sampleProject | null = null) {
  const t = createFakeTransport({ project });
  t.agents = roster;
  const discovers: PluginsDiscoverReq[] = [];
  const state = { answer };
  t.override.pluginsDiscover = (req) => {
    discovers.push(req);
    return state.answer(req);
  };
  await mount(<App transport={t} initialPage="explore" />);
  return { t, discovers, state };
}

const choice = () => document.querySelector("[data-plugin-choice]");
const choices = () => [...document.querySelectorAll("[data-plugin-agent]")].map((node) => node.getAttribute("data-plugin-agent"));
const agentButton = (id: string) => document.querySelector<HTMLButtonElement>(`[data-plugin-agent="${id}"]`)!;
const scope = () => document.querySelector("[data-scope]");
const checking = () => document.querySelector("[data-plugin-checking]");
const superpowers = (agents: SkillCandidatesDto["plugin_agents"] = ["claude", "codex", "gemini", "cursor"]) => listing(["skills/brainstorming"], agents, "obra/superpowers");

describe("plugin choices of a pasted repository are verified first", () => {
  it("checks each installed manifest agent once for the exact repository and shows no option until its answer is in", async () => {
    const pending: Partial<Record<AgentId, ReturnType<typeof deferred<PluginListDto>>>> = {};
    const { t, discovers } = await open((req) => {
      pending[req.agent] = deferred<PluginListDto>();
      return pending[req.agent]!.promise;
    });
    await paste(t, "https://github.com/obra/superpowers", superpowers());
    // Cursor is missing on this computer: it is neither asked nor offered.
    expect(discovers).toEqual([
      { agent: "claude", query: "", repository: "obra/superpowers" },
      { agent: "codex", query: "", repository: "obra/superpowers" },
      { agent: "gemini", query: "", repository: "obra/superpowers" },
    ]);
    expect(choices()).toEqual([]);
    expect(checking()?.textContent).toBe("Checking which agents can open obra/superpowers as a plugin…");
    // The skill folder is reviewable at once.
    expect(document.querySelector('[data-candidate="skills/brainstorming"] button')?.hasAttribute("disabled")).toBe(false);
    expect(t.reviewRequests).toHaveLength(0);

    // Claude reports nothing for this repository: no Claude option, and still no option while the others check.
    await emit(() => pending.claude!.resolve(ready([])));
    expect(choices()).toEqual([]);
    await emit(() => pending.gemini!.resolve(ready([installedRow])));
    expect(choices()).toEqual(["gemini"]);
    expect(checking()).not.toBeNull();
    await emit(() => pending.codex!.resolve(ready([catalogRow])));
    expect(choices()).toEqual(["codex", "gemini"]);
    expect(checking()).toBeNull();
    expect(choice()?.textContent).not.toContain("Cursor");
    expect(choice()?.textContent).not.toContain("Claude Code");
    expect(discovers).toHaveLength(3);
  });

  it("omits the card on a clean all-empty or unsupported result and keeps the skill folders", async () => {
    const { t, discovers } = await open(async (req) =>
      req.agent === "gemini" ? { status: "unsupported", message: null, plugins: [] } : req.agent === "codex" ? ready([{ ...catalogRow, revision: null }]) : ready([]),
    );
    await paste(t, "https://github.com/obra/superpowers", superpowers());
    expect(discovers).toHaveLength(3);
    // A Codex row without a revision cannot be installed, so it is no choice either.
    expect(choice()).toBeNull();
    expect(choices()).toEqual([]);
    expect(document.querySelector('[data-candidate="skills/brainstorming"]')).not.toBeNull();
    await click(button("Review this folder"));
    expect(t.reviewRequests).toEqual([{ spec: { repo: "obra/superpowers", path: "skills/brainstorming", ref: commit } }]);
  });

  it("offers a retry for a failed or unavailable check, never a dead button", async () => {
    let calls = 0;
    const { t, discovers, state } = await open(async (req) => {
      calls += 1;
      if (req.agent === "codex") throw { code: "E_PLUGIN", message: "Codex did not answer.", hint: null };
      if (req.agent === "gemini") return { status: "unavailable", message: "Gemini CLI could not be asked.", plugins: [] };
      return ready([]);
    });
    await paste(t, "https://github.com/obra/superpowers", superpowers());
    expect(choices()).toEqual([]);
    const failure = document.querySelector("[data-plugin-check-failed]")!;
    expect(failure.textContent).toContain("Codex could not be checked.");
    expect(failure.textContent).toContain("Gemini CLI could not be checked.");
    expect(failure.textContent).not.toContain("Claude Code");
    expect(calls).toBe(3);
    state.answer = async (req) => (req.agent === "codex" ? ready([catalogRow]) : ready([]));
    await click(button("Check again"));
    // Only the two failed agents are asked again.
    expect(discovers.slice(3).map((req) => req.agent)).toEqual(["codex", "gemini"]);
    expect(choices()).toEqual(["codex"]);
    expect(document.querySelector("[data-plugin-check-failed]")).toBeNull();
  });

  it("opens a verified choice with its own answer, without reading again, and does not ask again on tab or page round trips", async () => {
    const { t, discovers } = await open(async (req) => (req.agent === "codex" ? ready([catalogRow]) : ready([])));
    await paste(t, "https://github.com/obra/superpowers", superpowers());
    expect(discovers).toHaveLength(3);
    await click(agentButton("codex"));
    expect(discovers).toHaveLength(3);
    expect(scope()?.textContent).toContain("Plugin results for obra/superpowers in Codex");
    expect(document.querySelector('[data-plugin="ponytail@ponytail"] [data-action="install"]')).not.toBeNull();
    await click(button("Back to skill choices"));
    expect(document.activeElement).toBe(agentButton("codex"));
    await click(document.querySelector<HTMLButtonElement>('[data-kind="plugin"]')!);
    await click(document.querySelector<HTMLButtonElement>('[data-kind="skill"]')!);
    await click(button("Plugin Management"));
    await click(button("Find Skills & Plugins"));
    expect(choices()).toEqual(["codex"]);
    await click(agentButton("codex"));
    expect(discovers).toHaveLength(3);
  });

  it("checks a fresh submission of the same repository again", async () => {
    const { t, discovers, state } = await open(async () => ready([]));
    await paste(t, "https://github.com/obra/superpowers", superpowers());
    expect(choice()).toBeNull();
    // Codex installed the plugin outside OAH; reviewing the repository again finds it.
    state.answer = async (req) => (req.agent === "codex" ? ready([installedRow]) : ready([]));
    await paste(t, "https://github.com/obra/superpowers", superpowers());
    expect(discovers).toHaveLength(6);
    expect(choices()).toEqual(["codex"]);
  });

  it("never lets a late answer for an earlier repository show as a choice of the next one", async () => {
    const first = deferred<PluginListDto>();
    const { t } = await open((req) => (req.repository === "obra/superpowers" ? first.promise : Promise.resolve(ready([]))));
    await paste(t, "https://github.com/obra/superpowers", superpowers(["codex"]));
    expect(checking()).not.toBeNull();
    await paste(t, "https://github.com/other/second", listing(["skills/a"], ["codex"], "other/second"));
    await emit(() => first.resolve(ready([catalogRow])));
    expect(choice()).toBeNull();
    expect(choices()).toEqual([]);
  });

  it("drops an answer read under the previous project and checks the new project for itself", async () => {
    const answers: Array<ReturnType<typeof deferred<PluginListDto>>> = [];
    const { t, discovers } = await open(() => {
      answers.push(deferred<PluginListDto>());
      return answers.at(-1)!.promise;
    }, sampleProject);
    await paste(t, "https://github.com/obra/superpowers", superpowers(["codex"]));
    expect(discovers).toHaveLength(1);
    t.override.projectOpenDialog = async () => ({ ...sampleProject, id: "second-project", root: "/example/second" });
    await click(button("Switch Project…"));
    expect(discovers).toHaveLength(2);
    await emit(() => answers[0]!.resolve(ready([catalogRow])));
    expect(choices()).toEqual([]);
    await emit(() => answers[1]!.resolve(ready([])));
    expect(choice()).toBeNull();
  });
});

describe("a repository that is also a plugin", () => {
  it("waits for a choice even with one skill folder, and reviews nothing", async () => {
    const { t } = await open();
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"], ["claude", "codex"]));
    expect(choice()?.textContent).toContain("Open dietrichgebert/ponytail as a plugin");
    expect(choices()).toEqual(["claude", "codex"]);
    expect(document.querySelector('[data-candidate="skills/a"]')).not.toBeNull();
    expect(t.reviewRequests).toHaveLength(0);
    // The per-folder path stays pinned to the listed commit.
    await click(button("Review this folder"));
    expect(t.reviewRequests).toEqual([{ spec: { repo: "dietrichgebert/ponytail", path: "skills/a", ref: commit } }]);
  });

  it("still reviews the only folder of a skill-only listing at once", async () => {
    const { t, discovers } = await open();
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"]));
    expect(choice()).toBeNull();
    expect(discovers).toHaveLength(0);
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

  it("opens the verified answer scoped to the agent and exact repository, and installs only after confirming", async () => {
    const { t, discovers } = await open();
    t.override.pluginApply = async () => ({ status: "applied", message: null });
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a", "skills/b"], ["claude", "codex"]));
    expect(discovers).toHaveLength(2);
    await click(agentButton("codex"));
    expect(discovers).toHaveLength(2);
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
    expect(discovers).toHaveLength(3);
    expect(discovers.at(-1)).toEqual({ agent: "codex", query: "", repository: "dietrichgebert/ponytail" });
  });

  it("offers Plugin Management, not install, for an exact installed row", async () => {
    const { t } = await open(async () => ready([installedRow]));
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing([], ["codex"]));
    await click(agentButton("codex"));
    expect(document.querySelector('[data-action="install"]')).toBeNull();
    expect(document.querySelector("[data-already-installed]")).not.toBeNull();
    expect(document.querySelector("[data-scope-guidance]")).toBeNull();
    await click(button("See Codex plugins in Plugin Management"));
    expect(document.querySelector("h1")?.textContent).toBe("Plugin Management");
  });

  it("explains the native route after reading a verified choice again finds nothing, and no longer offers that choice", async () => {
    const { t, state } = await open(async (req) => (req.agent === "codex" ? ready([catalogRow]) : ready([installedRow])));
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"], ["codex", "gemini"]));
    await click(agentButton("codex"));
    state.answer = async () => ready([]);
    await click(button("Read again"));
    const guidance = document.querySelector("[data-scope-guidance]")!;
    expect(guidance.textContent).toContain("Check the installation instructions for dietrichgebert/ponytail in Codex or on GitHub, then read again.");
    await click(button("Open dietrichgebert/ponytail on GitHub"));
    expect(t.openedRepositories).toEqual(["dietrichgebert/ponytail"]);
    // Back at the choices the Codex positive is gone, and focus goes to the remaining choice.
    await click(button("Back to skill choices"));
    expect(choices()).toEqual(["gemini"]);
    expect(document.activeElement).toBe(agentButton("gemini"));
  });

  it("puts focus on the skill folders when reading again leaves no choice at all", async () => {
    const { t, state } = await open(async () => ready([catalogRow]));
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"], ["codex"]));
    await click(agentButton("codex"));
    state.answer = async () => ready([]);
    await click(button("Read again"));
    await click(button("Back to skill choices"));
    expect(choice()).toBeNull();
    expect(document.activeElement).toBe(document.querySelector(".skill-folders h2"));
  });

  it("names the repository and the agent once each in Korean guidance", async () => {
    Object.defineProperty(window.navigator, "languages", { configurable: true, get: () => ["ko-KR"] });
    try {
      const { t, state } = await open();
      await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a"], ["codex"]));
      expect(choice()?.textContent).toContain("아래 에이전트가 이 저장소를 이미 설치했거나 설치할 수 있다고 알렸습니다.");
      await click(agentButton("codex"));
      state.answer = async () => ({ ...ready([]), message: "Check this repository in the Codex plugin marketplace." });
      await click(button("다시 읽기"));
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
    // Only the two checks of the listing; opening and reopening read nothing.
    expect(discovers.filter((req) => req.repository)).toHaveLength(2);
    expect(discovers.filter((req) => !req.repository)).toHaveLength(0);
  });

  it("keeps a slow read again of one agent off another agent's result", async () => {
    const { t, state } = await open(async (req) => ready([{ ...catalogRow, id: `${req.agent}-row`, name: `${req.agent}-row` }]));
    await paste(t, "https://github.com/dietrichgebert/ponytail", listing(["skills/a", "skills/b"], ["claude", "codex"]));
    await click(agentButton("codex"));
    const slow = deferred<PluginListDto>();
    state.answer = () => slow.promise;
    await click(button("Read again"));
    // Reading again shows loading, not the old rows or the project-stale notice.
    expect(document.querySelector(".plugin-scoped .apply-status")?.textContent).toContain("Reading Codex for dietrichgebert/ponytail");
    expect(document.querySelector('[data-plugin="codex-row"]')).toBeNull();
    expect(document.querySelector("[data-scope-stale]")).toBeNull();
    await click(button("Back to skill choices"));
    await click(agentButton("claude"));
    await emit(() => slow.resolve(ready([{ ...catalogRow, id: "late-codex", name: "late-codex" }])));
    expect(document.querySelector('[data-plugin="claude-row"]')).not.toBeNull();
    expect(document.querySelector('[data-plugin="late-codex"]')).toBeNull();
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
    expect(discovers).toHaveLength(reads + 1);
    expect(discovers.at(-1)).toEqual({ agent: "codex", query: "", repository: "other/second" });
    await click(agentButton("codex"));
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
});

describe("a finished write and a new repository review", () => {
  const url = "https://github.com/dietrichgebert/ponytail";
  const two = (agents: AgentId[]) => listing(["skills/a", "skills/b"], agents);
  const tab = (kind: string) => document.querySelector<HTMLButtonElement>(`[data-kind="${kind}"]`)!;
  const confirmation = () => document.querySelector('[data-panel="plugin"]:not([hidden]) [aria-label="Confirm plugin action"]');
  const offered = () => document.querySelector('[data-panel="plugin"]:not([hidden]) [data-action="install"]');
  const second = { ...sampleProject, id: "second-project", root: "/example/second" };
  const rail = (name: string) => click(button(name));

  /** Opens the Codex choice, confirms the install and leaves the write unanswered. */
  async function installing(project: typeof sampleProject | null = null, agents: AgentId[] = ["claude", "codex"]) {
    const harness = await open(undefined, project);
    const write = deferred<{ status: "applied"; message: null }>();
    harness.t.override.pluginApply = () => write.promise;
    await paste(harness.t, url, two(agents));
    await click(agentButton("codex"));
    await click(button("Install…"));
    await click(button("Install"));
    expect(harness.t.pluginApplyRequests).toHaveLength(1);
    const finish = () => emit(() => write.resolve({ status: "applied", message: null }));
    const installedAfterwards: Answer = async (req) => (req.agent === "codex" ? ready([installedRow]) : ready([catalogRow]));
    return { ...harness, finish, installedAfterwards, codexReads: () => harness.discovers.filter((req) => req.agent === "codex").length };
  }

  it("does not revive an old confirmation through Plugins after the same repo is reviewed again", async () => {
    const { t, state, discovers } = await open();
    await paste(t, url, two(["codex"]));
    await click(agentButton("codex"));
    await click(button("Install…"));
    expect(confirmation()).not.toBeNull();
    await click(tab("skill"));
    await click(tab("plugin"));
    // An ordinary round trip keeps the choice and its confirmation.
    expect(confirmation()).not.toBeNull();
    await click(tab("skill"));
    state.answer = async () => ready([]);
    await paste(t, url, two(["codex"]));
    expect(discovers).toHaveLength(2);
    expect(choices()).toEqual([]);
    await click(tab("plugin"));
    expect(scope()).toBeNull();
    expect(confirmation()).toBeNull();
    expect(t.pluginApplyRequests).toHaveLength(0);
  });

  it("retires the choice as soon as the new review starts, before it has listed anything", async () => {
    const { t } = await open();
    await paste(t, url, two(["codex"]));
    await click(agentButton("codex"));
    await click(tab("skill"));
    await act(async () => document.querySelector<HTMLFormElement>("form.review-form")!.requestSubmit());
    await flush();
    await click(tab("plugin"));
    expect(scope()).toBeNull();
  });

  it("rechecks a finished install when its verified choice remains reachable after opening another provider", async () => {
    const run = await installing();
    await click(tab("skill"));
    await click(agentButton("claude"));
    await click(button("Install…"));
    run.state.answer = run.installedAfterwards;
    await run.finish();
    // The other provider's result and confirmation stay as they were.
    expect(scope()?.textContent).toContain("in Claude Code");
    expect(confirmation()).not.toBeNull();
    expect(document.querySelector("[data-outcome]")).toBeNull();
    expect(run.codexReads()).toBe(2);
    expect(run.discovers.filter((req) => req.agent === "claude")).toHaveLength(1);
    await click(button("Back to skill choices"));
    await click(agentButton("codex"));
    expect(scope()?.textContent).toContain("in Codex");
    expect(run.codexReads()).toBe(2);
    expect(offered()).toBeNull();
  });

  it("drops a confirmation opened on the pre-write answer of a reopened choice", async () => {
    const run = await installing();
    await click(tab("skill"));
    await click(agentButton("claude"));
    await click(button("Back to skill choices"));
    await click(agentButton("codex"));
    await click(button("Install…"));
    run.state.answer = run.installedAfterwards;
    await run.finish();
    expect(scope()?.textContent).toContain("in Codex");
    expect(confirmation()).toBeNull();
    expect(offered()).toBeNull();
    expect(run.codexReads()).toBe(2);
    expect(run.t.pluginApplyRequests).toHaveLength(1);
    expect(document.activeElement?.closest("[data-scope]")).not.toBeNull();
  });

  it("never keeps a read that began before the write finished, on a fresh listing of the same repository", async () => {
    const run = await installing(null, ["codex"]);
    const early = deferred<PluginListDto>();
    run.state.answer = () => early.promise;
    await click(tab("skill"));
    await paste(run.t, url, two(["codex"]));
    expect(run.codexReads()).toBe(2);
    run.state.answer = run.installedAfterwards;
    await run.finish();
    expect(run.codexReads()).toBe(3);
    await emit(() => early.resolve(ready([catalogRow])));
    await click(agentButton("codex"));
    expect(offered()).toBeNull();
    expect(run.codexReads()).toBe(3);
  });

  it("does not read another repository when the written one is no longer listed", async () => {
    const run = await installing(null, ["codex"]);
    await click(tab("skill"));
    await paste(run.t, "https://github.com/other/second", listing(["skills/a"], ["codex"], "other/second"));
    const reads = run.discovers.length;
    await run.finish();
    expect(run.discovers).toHaveLength(reads);
  });

  it("reads again only under the open project after the page was left and the project switched", async () => {
    const run = await installing(sampleProject, ["codex"]);
    await rail("Settings");
    run.t.override.projectOpenDialog = async () => second;
    await click(button("Switch Project…"));
    run.state.answer = run.installedAfterwards;
    await run.finish();
    // Nothing on screen asks about the repository, so nothing is read.
    expect(run.codexReads()).toBe(1);
    await rail("Find Skills & Plugins");
    expect(run.codexReads()).toBe(2);
    await click(agentButton("codex"));
    expect(offered()).toBeNull();
  });

  it("keeps four native checks active at once across successive listings", async () => {
    const answers: Array<ReturnType<typeof deferred<PluginListDto>>> = [];
    let settled = 0;
    const { t, discovers } = await open(() => {
      const pending = deferred<PluginListDto>();
      answers.push(pending);
      return pending.promise;
    });
    const active = () => discovers.length - settled;
    const settle = async (index: number, value: PluginListDto) => {
      settled += 1;
      await emit(() => answers[index]!.resolve(value));
    };
    const candidates: AgentId[] = ["claude", "codex", "gemini"];
    await paste(t, url, two(candidates));
    expect(discovers).toHaveLength(3);
    await paste(t, url, two(candidates));
    expect(active()).toBe(4);
    await paste(t, url, two(candidates));
    expect(active()).toBe(4);
    expect(checking()).not.toBeNull();
    // Each freed slot goes to the listing on screen; calls queued for replaced listings are never made.
    await settle(0, ready([]));
    await settle(1, ready([]));
    await settle(2, ready([]));
    expect(discovers).toHaveLength(7);
    expect(active()).toBe(4);
    await settle(3, ready([]));
    await settle(4, { status: "error", message: null, plugins: [] });
    await settle(5, ready([catalogRow]));
    await settle(6, ready([]));
    expect(discovers).toHaveLength(7);
  });

  it("holds an explicit recheck until a slot is free", async () => {
    const answers: Array<ReturnType<typeof deferred<PluginListDto>>> = [];
    const pendingAnswer: Answer = () => {
      answers.push(deferred<PluginListDto>());
      return answers.at(-1)!.promise;
    };
    const { t, discovers, state } = await open(pendingAnswer);
    await paste(t, url, two(["claude", "codex", "gemini"]));
    // Three slots stay taken by the replaced listing.
    state.answer = async (req) => (req.agent === "codex" ? ready([catalogRow]) : req.agent === "claude" ? { status: "error", message: null, plugins: [] } : ready([]));
    await paste(t, url, two(["claude", "codex"]));
    expect(choices()).toEqual(["codex"]);
    state.answer = pendingAnswer;
    await click(agentButton("codex"));
    await click(button("Read again"));
    expect(discovers).toHaveLength(6);
    await click(button("Back to skill choices"));
    await click(button("Check again"));
    expect(discovers).toHaveLength(6);
    expect(checking()).not.toBeNull();
    await emit(() => answers[0]!.resolve(ready([])));
    expect(discovers).toHaveLength(7);
    expect(discovers.at(-1)?.agent).toBe("claude");
    await emit(() => answers.forEach((answer) => answer.resolve(ready([]))));
  });

  it("never makes a queued call of a project that is no longer open", async () => {
    const answers: Array<ReturnType<typeof deferred<PluginListDto>>> = [];
    const { t, discovers } = await open(() => {
      answers.push(deferred<PluginListDto>());
      return answers.at(-1)!.promise;
    }, sampleProject);
    const candidates: AgentId[] = ["claude", "codex", "gemini"];
    await paste(t, url, two(candidates));
    await paste(t, url, two(candidates));
    expect(discovers).toHaveLength(4);
    await rail("Settings");
    t.override.projectOpenDialog = async () => second;
    await click(button("Switch Project…"));
    await emit(() => answers.slice(0, 4).forEach((answer) => answer.resolve(ready([]))));
    expect(discovers).toHaveLength(4);
    await rail("Find Skills & Plugins");
    expect(discovers).toHaveLength(7);
    await emit(() => answers.forEach((answer) => answer.resolve(ready([]))));
  });
});

describe("a plugin action on any screen retires what was read before it", () => {
  const url = "https://github.com/dietrichgebert/ponytail";
  const found = (agents: AgentId[]) => listing(["skills/a", "skills/b"], agents);
  const rail = (name: string) => click(button(name));
  const kind = (id: string) => click(document.querySelector<HTMLButtonElement>(`[data-kind="${id}"]`)!);
  const shownInstall = () => document.querySelector('[data-panel="plugin"]:not([hidden]) [data-action="install"]');
  const searchCodex = async () => {
    await kind("plugin");
    await click(document.querySelector<HTMLButtonElement>('.plugin-discovery [data-agent="codex"]')!);
    await click(button("Search"));
  };
  const managed: PluginDto = { ...installedRow, actions: ["disable", "update", "remove"], revision: "inv-1" };
  const managedRow = () => document.querySelector('.plugins [data-plugin="ponytail@ponytail"]');
  const disable = async () => {
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-action="disable"]')!);
    await click(document.querySelector<HTMLButtonElement>(".plugin-confirm .tool-save")!);
  };

  it("retires an exact offer after a regular catalog install of the same agent, and keeps another agent's answer", async () => {
    const { t, state, discovers } = await open();
    t.override.pluginApply = async () => {
      state.answer = async () => ready([installedRow]);
      return { status: "applied", message: null };
    };
    await paste(t, url, found(["claude", "codex"]));
    await click(agentButton("codex"));
    await click(button("Regular plugin search"));
    await click(button("Search"));
    await click(button("Install…"));
    await click(button("Install"));
    expect(t.pluginApplyRequests[0]?.repository).toBeUndefined();
    await kind("skill");
    await click(agentButton("codex"));
    const exact = (agent: AgentId) => discovers.filter((req) => req.repository && req.agent === agent);
    expect(exact("codex")).toHaveLength(2);
    expect(exact("claude")).toHaveLength(1);
    expect(shownInstall()).toBeNull();
  });

  it("retires a regular catalog offer after a repository install", async () => {
    const { t, state } = await open();
    t.override.pluginApply = async () => {
      state.answer = async () => ready([installedRow]);
      return { status: "applied", message: null };
    };
    await searchCodex();
    expect(shownInstall()).not.toBeNull();
    await kind("skill");
    await paste(t, url, found(["codex"]));
    await click(agentButton("codex"));
    await click(button("Install…"));
    await click(button("Install"));
    await click(button("Regular plugin search"));
    expect(shownInstall()).toBeNull();
    await click(button("Search"));
    expect(document.querySelector('[data-panel="plugin"]:not([hidden]) [data-already-installed]')).not.toBeNull();
  });

  it("retires exact answers and a search begun while a Plugin Management action was running, without reviving a late one", async () => {
    const { t, state, discovers } = await open();
    const write = deferred<{ status: "applied"; message: null }>();
    t.override.pluginsInstalled = async () => ready([managed]);
    t.override.pluginApply = () => write.promise;
    await paste(t, url, found(["codex"]));
    await rail("Plugin Management");
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-agent="codex"]')!);
    await disable();
    await rail("Find Skills & Plugins");
    await searchCodex();
    expect(shownInstall()).not.toBeNull();
    await click(button("Install…"));
    const late = deferred<PluginListDto>();
    const before = discovers.length;
    state.answer = async () => ready([]);
    await emit(() => write.resolve({ status: "applied", message: null }));
    // The offer and its confirmation are gone, and only the listing on screen was checked again.
    expect(shownInstall()).toBeNull();
    expect(document.querySelector('[aria-label="Confirm plugin action"]')).toBeNull();
    expect(discovers.slice(before)).toEqual([{ agent: "codex", query: "", repository: "dietrichgebert/ponytail" }]);
    expect(choices()).toEqual([]);

    // A search still running when the next action settles never lands.
    await rail("Plugin Management");
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-agent="codex"]')!);
    const next = deferred<{ status: "applied"; message: null }>();
    t.override.pluginApply = () => next.promise;
    await disable();
    await rail("Find Skills & Plugins");
    state.answer = () => late.promise;
    await searchCodex();
    state.answer = async () => ready([]);
    await emit(() => next.resolve({ status: "applied", message: null }));
    await emit(() => late.resolve(ready([catalogRow])));
    expect(shownInstall()).toBeNull();
  });

  it("reads the Plugin Management list again when an action begun in discovery settles, dropping the earlier read", async () => {
    const { t } = await open();
    const write = deferred<{ status: "applied"; message: null }>();
    const reads: Array<ReturnType<typeof deferred<PluginListDto>>> = [];
    t.override.pluginsInstalled = () => {
      reads.push(deferred<PluginListDto>());
      return reads.at(-1)!.promise;
    };
    t.override.pluginApply = () => write.promise;
    await searchCodex();
    await click(button("Install…"));
    await click(button("Install"));
    await rail("Plugin Management");
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-agent="codex"]')!);
    const first = reads.length;
    await emit(() => reads[first - 1]!.resolve(ready([managed])));
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-action="disable"]')!);
    await click(button("Cancel"));
    await click(button("Read again"));
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-action="disable"]')!);
    const outstanding = reads.length;
    await emit(() => write.resolve({ status: "applied", message: null }));
    expect(reads).toHaveLength(outstanding + 1);
    expect(managedRow()).toBeNull();
    expect(document.querySelector('[aria-label="Confirm plugin action"]')).toBeNull();
    await emit(() => reads[outstanding - 1]!.resolve(ready([managed])));
    expect(managedRow()).toBeNull();
    await emit(() => reads[outstanding]!.resolve(ready([])));
    expect(document.querySelector('[data-list-state="empty"]')).not.toBeNull();
  });

  it("reads the list once after its own action and keeps focus on the screen", async () => {
    const { t } = await open();
    let current = managed;
    let reads = 0;
    t.override.pluginsInstalled = async () => {
      reads += 1;
      return ready([current]);
    };
    t.override.pluginApply = async () => {
      current = { ...managed, enabled: false, actions: ["enable"], revision: "inv-2" };
      return { status: "applied", message: null };
    };
    await rail("Plugin Management");
    await click(document.querySelector<HTMLButtonElement>('.plugins [data-agent="codex"]')!);
    const before = reads;
    await disable();
    expect(reads).toBe(before + 1);
    expect(document.querySelector('.plugins [data-action="enable"]')).not.toBeNull();
    expect(document.querySelector('[data-outcome="applied"]')).not.toBeNull();
    expect(document.activeElement).toBe(document.querySelector('.plugins [data-agent="codex"]'));
  });

  it("does not replay another agent's search when a write left behind fails, and still re-reads its own", async () => {
    const { t, discovers } = await open();
    const write = deferred<{ status: "applied"; message: null }>();
    t.override.pluginApply = () => write.promise;
    const pick = (agent: AgentId) => click(document.querySelector<HTMLButtonElement>(`.plugin-discovery [data-agent="${agent}"]`)!);
    const regular = (agent: AgentId) => discovers.filter((req) => !req.repository && req.agent === agent);
    await kind("plugin");
    await pick("claude");
    await click(button("Search"));
    await pick("codex");
    await click(button("Search"));
    await click(button("Install…"));
    await click(button("Install"));
    await kind("skill");
    await paste(t, url, found(["claude"]));
    await click(agentButton("claude"));
    await click(button("Regular plugin search"));
    expect(shownInstall()).not.toBeNull();
    await emit(() => write.reject({ code: "OAH_PLUGIN_APPLY", message: "refused", hint: null }));
    expect(regular("claude")).toHaveLength(1);
    expect(shownInstall()).not.toBeNull();
    expect(document.querySelector("[data-outcome]")).toBeNull();

    // The same agent's search on screen still runs again after its own write.
    t.override.pluginApply = async () => ({ status: "applied", message: null });
    await click(button("Install…"));
    await click(button("Install"));
    expect(regular("claude")).toHaveLength(2);
  });

  it("requires a new confirmation after Read again changes the same row revision", async () => {
    const { t, state } = await open();
    await paste(t, url, found(["codex"]));
    await click(agentButton("codex"));
    await click(button("Install…"));
    state.answer = async () => ready([{ ...catalogRow, revision: "fresh-revision" }]);
    await click(button("Read again"));
    expect(document.querySelector('[aria-label="Confirm plugin action"]')).toBeNull();
    expect(t.pluginApplyRequests).toHaveLength(0);
    await click(button("Install…"));
    await click(button("Install"));
    expect(t.pluginApplyRequests).toEqual([{ agent: "codex", id: catalogRow.id, action: "install", repository: "dietrichgebert/ponytail", revision: "fresh-revision" }]);
  });
});
