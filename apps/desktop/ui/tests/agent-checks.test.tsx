// 한국어: 에이전트 기능 확인·설치·업데이트·모델 선택 테스트 — 일곱 에이전트가 각자 확인을 요청하고, 결과는 그 행 옆에만 보이며, 설치·업데이트·모델 저장은 누를 때만 그 에이전트에 대해 요청됨을 가짜 전송 계층으로 확인한다 (네이티브 통합 아님).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { AgentId, AgentMaintenanceReq, AgentMaintenanceResult, AgentStatusDto, Capabilities, TaskEvent } from "../src/contract";
import { button, click, emit, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred, type FakeTransport } from "./support/fakeTransport";
import { syntheticAgentList, syntheticAgents, syntheticCapabilityResults } from "./support/synthetic";
import { createSyntheticTransport } from "./support/syntheticTransport";
import { checkUpdate, createAgentWorkStore } from "../src/agentWork";

afterEach(async () => {
  await unmount();
});

const KEYS: Array<keyof Capabilities> = [
  "detect", "sign_in", "skills_link", "native_switch", "model_read", "model_write", "hook_prompt", "pack_update",
];
const IDS: AgentId[] = ["claude", "codex", "gemini", "copilot", "opencode", "antigravity", "cursor"];

const cardOf = (id: string) => document.querySelector(`article.agent-card[data-agent="${id}"]`);
const row = (id: string, key: keyof Capabilities) => cardOf(id)?.querySelector(`[data-capability="${key}"]`);
const rowButton = (id: string, key: keyof Capabilities) => row(id, key)!.querySelector<HTMLButtonElement>(".capability-check-button")!;
const rowResult = (id: string, key: keyof Capabilities) => row(id, key)?.querySelector(".capability-result");
const statusWords = (scope: Element | null | undefined) => scope?.querySelector(".status-words")?.textContent;
const openCard = (id: string) => click(document.querySelector<HTMLButtonElement>(`.roster-item[data-agent="${id}"]`)!);
const fact = (id: string, name: string) => cardOf(id)?.querySelector(`[data-fact="${name}"]`)?.textContent ?? "";
const announced = (id: string) => document.querySelector(`[data-announce="${id}"]`)?.textContent ?? "";
const updateAvailable = (current_version: string, available_version: string): AgentMaintenanceResult => ({
  state: "available", current_version, available_version,
  update_offer: { id: `offer-${available_version}`, mode: "exact-version" },
});

/** Mounts the app with `list` in the cache after its first probe; maintenance answers come from `answer`. */
async function loaded(list: AgentStatusDto[] = syntheticAgentList, answer?: (req: AgentMaintenanceReq) => AgentMaintenanceResult | Promise<AgentMaintenanceResult>) {
  const t = createFakeTransport();
  if (answer) t.override.agentMaintenance = async (req) => answer(req);
  await mount(<App transport={t} />);
  t.agents = list;
  await emit(() => t.emitProbe({ event: "done", data: list }));
  return t;
}

/** Answers the newest capability probe with the synthetic results for `id`. */
function answerChecks(t: FakeTransport, id: AgentId, base: AgentStatusDto[] = syntheticAgentList, at = "2026-11-30T09:10:00Z") {
  const req = t.probeRequests.at(-1)!;
  const table = syntheticCapabilityResults[id as keyof typeof syntheticCapabilityResults];
  const agent = base.find((item) => item.id === id)!;
  const results = Object.fromEntries((req.capability_checks ?? []).map((key) => [key, table[key]]));
  return emit(() => t.emitProbe({ event: "done", data: [{ ...agent, checked_at: at, capability_results: results }] }));
}

describe("on-demand capability checks", () => {
  it("lets all seven agents reach the check of every row, and a check names only that agent", async () => {
    const t = await loaded();
    for (const id of IDS) {
      await openCard(id);
      expect(cardOf(id), id).not.toBeNull();
      expect(cardOf(id)!.querySelectorAll(".capability-check-button"), id).toHaveLength(8);
      for (const key of KEYS) expect(rowButton(id, key).getAttribute("aria-label"), `${id}.${key}`).toMatch(/^Check .+ for .+ on this computer$/);
      const before = t.probeRequests.length;
      await click(rowButton(id, "skills_link"));
      expect(t.probeRequests.length, id).toBe(before + 1);
      // One agent, the one row, no focus probe, and sign-in left at core's default.
      expect(t.probeRequests.at(-1), id).toEqual({ agents: [id], focus: false, capability_checks: ["skills_link"] });
      await answerChecks(t, id);
    }
    // Opening and checking never asked about another agent, and never installed, updated or saved anything.
    expect(t.probeRequests.slice(1).every((req) => req.agents?.length === 1)).toBe(true);
    expect(t.maintenanceRequests.every((req) => req.action === "check-update")).toBe(true);
    expect(new Set(t.maintenanceRequests.map((req) => req.agent))).toEqual(new Set(["claude", "codex", "gemini", "opencode", "antigravity"]));
  });

  it("shows one automatic result per disposition beside its row and leaves OAH support and the count alone", async () => {
    const t = await loaded();
    await openCard("codex");
    const summary = () => cardOf("codex")?.querySelector(".capability-details summary")?.textContent;
    const supportBefore = KEYS.map((key) => row("codex", key)?.getAttribute("data-state"));
    const countBefore = summary();

    await click(rowButton("codex", "detect"));
    expect(rowResult("codex", "detect")?.textContent).toBe("Checking…");
    await answerChecks(t, "codex");
    expect(rowResult("codex", "detect")?.getAttribute("data-result")).toBe("verified");
    expect(rowResult("codex", "detect")?.textContent).toBe("Check passed. The agent was found on this computer.");

    await click(rowButton("codex", "sign_in"));
    await answerChecks(t, "codex");
    expect(rowResult("codex", "sign_in")?.getAttribute("data-result")).toBe("failed");
    expect(rowResult("codex", "sign_in")?.textContent).toBe("Check did not pass. The agent's own status check reports no sign-in.");

    await click(rowButton("codex", "hook_prompt"));
    await answerChecks(t, "codex");
    expect(rowResult("codex", "hook_prompt")?.getAttribute("data-result")).toBe("unavailable");
    // An unavailable route is said as such: not a failure of this computer, and no request to check by hand.
    expect(rowResult("codex", "hook_prompt")?.textContent)
      .toBe("Cannot be checked here. This cannot be checked without changing the agent or running it.");
    expect(rowResult("codex", "hook_prompt")?.className).toContain("mark-neutral");
    expect(cardOf("codex")?.textContent).not.toMatch(/manually|by hand|yourself/i);

    expect(KEYS.map((key) => row("codex", key)?.getAttribute("data-state"))).toEqual(supportBefore);
    expect(summary()).toBe(countBefore);
    expect(announced("codex")).toBe("Prompt hook: Cannot be checked here. This cannot be checked without changing the agent or running it.");
  });

  it("checks all eight rows of one agent in one request and announces the count", async () => {
    const t = await loaded();
    await openCard("claude");
    const all = cardOf("claude")!.querySelector<HTMLButtonElement>('[data-action="check-all"]')!;
    expect(all.textContent).toBe("Check all 8 on this computer");
    await click(all);
    expect(t.probeRequests.at(-1)).toEqual({ agents: ["claude"], focus: false, capability_checks: KEYS });
    expect(announced("claude")).toBe("Checking 8 capabilities of Claude Code…");
    // One run per agent at a time: the buttons say so without taking the keyboard focus away.
    expect(all.getAttribute("aria-disabled")).toBe("true");
    await click(rowButton("claude", "detect"));
    expect(t.probeRequests.filter((req) => req.capability_checks)).toHaveLength(1);
    await answerChecks(t, "claude");
    expect(KEYS.map((key) => rowResult("claude", key)?.getAttribute("data-result"))).toEqual([
      "verified", "verified", "verified", "unavailable", "verified", "unavailable", "unavailable", "unavailable",
    ]);
    expect(announced("claude")).toBe(
      "Checks finished for Claude Code: 4 passed, 0 did not pass, 4 cannot be checked here, 0 without a result.",
    );
    expect(all.getAttribute("aria-disabled")).toBeNull();
  });

  it("never reads a sign-in from installation, a configured method or saved connections", async () => {
    const t = await loaded();
    await openCard("gemini");
    await click(cardOf("gemini")!.querySelector<HTMLButtonElement>('[data-action="check-all"]')!);
    await answerChecks(t, "gemini");
    expect(rowResult("gemini", "detect")?.getAttribute("data-result")).toBe("verified");
    expect(rowResult("gemini", "sign_in")?.textContent)
      .toBe("Cannot be checked here. A sign-in method is set in the agent's settings. That alone is not a live sign-in.");
    expect(statusWords(cardOf("gemini"))).toBe("Sign-in unknown");
    expect(fact("gemini", "sign-in")).toBe(rowResult("gemini", "sign_in")?.textContent);

    await openCard("opencode");
    await click(rowButton("opencode", "sign_in"));
    await answerChecks(t, "opencode");
    expect(rowResult("opencode", "sign_in")?.textContent)
      .toBe("Cannot be checked here. Saved provider connections were found. They are saved settings, not a sign-in.");
    expect(statusWords(cardOf("opencode"))).toBe("Sign-in unknown");
    expect(row("opencode", "sign_in")?.getAttribute("data-state")).toBe("unknown");
  });

  it("says what happened when a check gives no result, is refused as busy or fails, and invents nothing", async () => {
    const t = await loaded();
    await openCard("antigravity");
    await click(rowButton("antigravity", "model_write"));
    await emit(() => t.emitProbe({ event: "done", data: [{ ...syntheticAgents.antigravity, checked_at: "2026-11-30T09:10:00Z" }] }));
    expect(rowResult("antigravity", "model_write")?.textContent).toBe("The check finished without a result for this row.");

    t.override.startAgentsProbe = async () => {
      throw { code: "OAH_TASK_BUSY", message: "An agents probe is already running.", hint: null };
    };
    await click(rowButton("antigravity", "detect"));
    expect(rowResult("antigravity", "detect")?.textContent).toBe("Another agent check is running. Try again when it ends.");

    t.override.startAgentsProbe = undefined;
    await click(rowButton("antigravity", "detect"));
    await emit(() => t.emitProbe({ event: "failed", data: { code: "OAH_FILE_IO", message: "raw text from a reader", hint: null } }));
    expect(rowResult("antigravity", "detect")?.textContent).toBe("The check did not finish (OAH_FILE_IO).");
    expect(cardOf("antigravity")?.textContent).not.toContain("raw text from a reader");
  });

  it("shows a newer result from the agent list over an older one of this window", async () => {
    const t = await loaded();
    await openCard("codex");
    await click(rowButton("codex", "sign_in"));
    await answerChecks(t, "codex", syntheticAgentList, "2026-11-30T09:10:00Z");
    expect(rowResult("codex", "sign_in")?.getAttribute("data-result")).toBe("failed");
    // A later check (another window, or core) signed it in; the list carries that result.
    t.agents = syntheticAgentList.map((agent) => agent.id === "codex"
      ? { ...agent, status: "ok", sign_in: "signed-in", checked_at: "2026-11-30T09:20:00Z", capability_results: { sign_in: { state: "verified", reason: "signed-in" } } }
      : agent);
    await emit(() => t.emitAgentsChanged({ agents: ["codex"] }));
    expect(rowResult("codex", "sign_in")?.getAttribute("data-result")).toBe("verified");
  });

  it("uses the capability result's order even when two sign-in checks land in one second", async () => {
    const t = await loaded();
    await openCard("claude");
    await click(rowButton("claude", "sign_in"));
    const claude = syntheticAgents.claude;
    const signedIn: AgentStatusDto = {
      ...claude, capability_results: { sign_in: { state: "verified", reason: "signed-in", revision: 7 } },
    };
    await emit(() => t.emitProbe({ event: "done", data: [signedIn] }));
    expect(rowResult("claude", "sign_in")?.getAttribute("data-result")).toBe("verified");
    const signedOut: AgentStatusDto = {
      ...claude, status: "not-signed-in", sign_in: "signed-out",
      capability_results: { sign_in: { state: "failed", reason: "signed-out", revision: 8 } },
    };
    t.agents = t.agents.map((agent) => agent.id === "claude" ? signedOut : agent);
    await emit(() => t.emitAgentsChanged({ agents: ["claude"] }));
    expect(rowResult("claude", "sign_in")?.getAttribute("data-result")).toBe("failed");
    expect(statusWords(cardOf("claude"))).toBe("Not signed in");
  });

  it("keeps the keyboard focus on a check button while its check runs and after it answers", async () => {
    const t = await loaded();
    await openCard("claude");
    const target = rowButton("claude", "model_read");
    expect(target.tabIndex).toBe(0);
    target.focus();
    await click(target);
    expect(document.activeElement).toBe(target);
    expect(target.getAttribute("aria-disabled")).toBe("true");
    await answerChecks(t, "claude");
    expect(document.activeElement).toBe(target);
    expect(target.textContent).toBe("Check again");
  });
});

describe("install, update and model choice", () => {
  it("opens a missing agent from the rail and installs it only on a deliberate click, then verifies that agent", async () => {
    const t = await loaded();
    await openCard("cursor");
    const card = cardOf("cursor")!;
    // The rail's collapsed group opens to show the selected row.
    expect(document.querySelector<HTMLDetailsElement>("details.not-installed")?.open).toBe(true);
    expect(document.querySelector('.roster-item[data-agent="cursor"]')?.getAttribute("aria-current")).toBe("page");
    // A missing agent is not asked about updates; the official page stays as a secondary link.
    expect(t.maintenanceRequests).toEqual([]);
    expect(card.querySelector("a.install-url")?.textContent).toBe("Official download page (cursor.com)");
    const install = card.querySelector<HTMLButtonElement>('[data-action="install"]')!;
    expect(install.textContent).toBe("Install Cursor");
    // The selected card's one prominent action.
    expect(install.className).toBe("agent-primary");
    expect(card.querySelectorAll(".agent-primary")).toHaveLength(1);

    const answer = deferred<AgentMaintenanceResult>();
    t.override.agentMaintenance = (req) => (req.action === "install" ? answer.promise : Promise.resolve({ state: "ready", models: [{ id: "provider/model-large", recommended: true }, { id: "provider/model-small" }] }));
    await click(install);
    expect(t.maintenanceRequests).toEqual([{ agent: "cursor", action: "install" }]);
    expect(fact("cursor", "operation")).toBe("Installing Cursor…");
    // A second click while it runs sends nothing.
    await click(install);
    expect(t.maintenanceRequests).toHaveLength(1);

    const probesBefore = t.probeRequests.length;
    await emit(() => answer.resolve({ state: "done" }));
    expect(t.probeRequests.length).toBe(probesBefore + 1);
    expect(t.probeRequests.at(-1)).toEqual({ agents: ["cursor"], focus: false, sign_in: true, capability_checks: ["sign_in"] });
    expect(fact("cursor", "operation")).toBe("The installer finished. OAH is checking Cursor on this computer again.");
    expect(t.maintenanceRequests.map((req) => req.action)).toEqual(["install", "list-models"]);

    const found: AgentStatusDto = { ...syntheticAgents.cursor, installed: true, status: "sign-in-unknown", version: "3.1.0", source: "/Applications/Cursor.app" };
    t.agents = syntheticAgentList.map((agent) => (agent.id === "cursor" ? found : agent));
    await emit(() => t.emitProbe({ event: "done", data: [found] }));
    expect(fact("cursor", "operation")).toBe("The installer finished. A new check found Cursor on this computer: 3.1.0.");
    expect(cardOf("cursor")?.querySelector(".agent-install")?.textContent).toBe("Installed");
    // Installing never picks or saves a model.
    expect(cardOf("cursor")?.querySelector("select")?.value).toBe("");
    expect(t.maintenanceRequests.some((req) => req.action === "use-model")).toBe(false);
  });

  it("shows an install failure in that card with a retry bound to the same agent", async () => {
    const t = await loaded(syntheticAgentList, (req) => (req.action === "install" ? { state: "failed", reason: "installer-failed" } : { state: "unavailable" }));
    await openCard("copilot");
    await click(cardOf("copilot")!.querySelector<HTMLButtonElement>('[data-action="install"]')!);
    expect(fact("copilot", "operation")).toBe("The install did not finish. The installer did not finish, so nothing was confirmed.");
    const retry = cardOf("copilot")!.querySelector<HTMLButtonElement>('[data-action="install"]')!;
    expect(retry.textContent).toBe("Try installing again");
    await click(retry);
    expect(t.maintenanceRequests).toEqual([{ agent: "copilot", action: "install" }, { agent: "copilot", action: "install" }]);
    // No rescan follows a failed install.
    expect(t.probeRequests.filter((req) => req.agents?.includes("copilot"))).toEqual([]);
  });

  it("reports an installer that ran but whose result could not be confirmed", async () => {
    await loaded(syntheticAgentList, (req) => req.action === "check-update"
      ? updateAvailable("0.163.0", "0.170.0")
      : { state: "failed", reason: "install-unconfirmed" });
    await openCard("codex");
    await click(button("Update to 0.170.0"));
    expect(fact("codex", "operation")).toBe("The installer finished. OAH could not confirm the expected installation. Use Rescan agents to check again.");
    expect(button("Update to 0.170.0").disabled).toBe(false);
  });

  it("checks for an update once on opening, shows Update only when one is available, and updates on click", async () => {
    let updated = false;
    const t = await loaded(syntheticAgentList, (req) => {
      if (req.action === "check-update" && req.agent === "claude") return updated
        ? { state: "up-to-date", current_version: "2.1.340" }
        : updateAvailable("2.1.332", "2.1.340");
      if (req.action === "check-update") return { state: "up-to-date", current_version: "0.163.0" };
      if (req.action === "update") {
        updated = true;
        return { state: "done", current_version: "2.1.340" };
      }
      return { state: "ready", models: [{ id: "provider/model-large", recommended: true }, { id: "provider/model-small" }], current_model: "provider/model-small" };
    });
    await openCard("codex");
    expect(fact("codex", "update")).toBe("Up to date (0.163.0).");
    expect(cardOf("codex")?.querySelector('[data-action="update"]')).toBeNull();

    await openCard("claude");
    expect(fact("claude", "update")).toBe("Update available: 2.1.340 (installed: 2.1.332).");
    const update = cardOf("claude")!.querySelector<HTMLButtonElement>('[data-action="update"]')!;
    expect(update.textContent).toBe("Update to 2.1.340");
    expect(update.className).toBe("agent-primary");
    expect(cardOf("claude")!.querySelectorAll(".agent-primary")).toHaveLength(1);
    // Going back and forth does not ask again; Check again does.
    await openCard("codex");
    await openCard("claude");
    expect(t.maintenanceRequests).toEqual([{ agent: "codex", action: "check-update" }, { agent: "claude", action: "check-update" }]);
    await click(button("Check again"));
    expect(t.maintenanceRequests.at(-1)).toEqual({ agent: "claude", action: "check-update" });

    const scanning = deferred<(event: TaskEvent<AgentStatusDto[]>) => void>();
    t.override.startAgentsProbe = async (req, onEvent) => {
      if (!req.agents) scanning.resolve(onEvent);
      return req.agents ? "verify-claude" : "manual-scan";
    };
    const rescan = button("↻ Rescan agents");
    await click(rescan);
    expect(rescan.disabled).toBe(true);
    await click(cardOf("claude")!.querySelector<HTMLButtonElement>('[data-action="update"]')!);
    expect(t.maintenanceRequests.slice(-2)).toEqual([
      { agent: "claude", action: "update", update_offer: "offer-2.1.340" }, { agent: "claude", action: "list-models" },
    ]);
    expect(t.probeRequests.at(-1)).toEqual({ agents: ["claude"], focus: false, sign_in: true, capability_checks: ["sign_in"] });
    const found: AgentStatusDto = { ...syntheticAgents.claude, version: "2.1.340", sign_in: "signed-in", status: "ok" };
    t.agents = syntheticAgentList.map((agent) => agent.id === "claude" ? found : agent);
    await emit(() => t.emitProbe({ event: "done", data: [found] }));
    expect(fact("claude", "operation")).toBe("The update finished. A new check found Claude Code on this computer: 2.1.340.");
    expect(fact("claude", "update")).toBe("Up to date (2.1.340).");
    expect(fact("claude", "sign-in")).toBe("Signed in. A live check on this computer confirmed it.");
    expect(rescan.disabled).toBe(true);
    const completeScan = await scanning.promise;
    await emit(() => completeScan({ event: "done", data: t.agents }));
    expect(rescan.disabled).toBe(false);
    // The model list is offered with the current model visible and picked; nothing was saved.
    expect(fact("claude", "current-model")).toBe("Current model: provider/model-small");
    const picker = cardOf("claude")!.querySelector<HTMLSelectElement>("select")!;
    expect(Array.from(picker.options).map((option) => option.textContent)).toEqual([
      "Choose a model", "provider/model-large (recommended)", "provider/model-small",
    ]);
    expect(picker.value).toBe("provider/model-small");
    expect(t.maintenanceRequests.some((req) => req.action === "use-model")).toBe(false);
  });

  it("refreshes the update answer when a rescan finds a different installation", async () => {
    const newer = deferred<AgentMaintenanceResult>();
    let updates = 0;
    const t = await loaded(syntheticAgentList, () => {
      updates += 1;
      return updates === 1
        ? { state: "up-to-date", current_version: "0.163.0" }
        : newer.promise;
    });
    await openCard("codex");
    expect(fact("codex", "update")).toBe("Up to date (0.163.0).");

    const codex = syntheticAgents.codex;
    t.agents = syntheticAgentList.map((agent) => agent.id === "codex"
      ? { ...codex, checked_at: "2026-11-30T09:11:00Z" }
      : agent);
    await emit(() => t.emitAgentsChanged({ agents: ["codex"] }));
    expect(updates).toBe(1);

    await click(button("↻ Rescan agents"));
    t.agents = syntheticAgentList.map((agent) => agent.id === "codex"
      ? { ...codex, version: "0.162.0", source: "~/.local/bin/codex" }
      : agent);
    await emit(() => t.emitProbe({ event: "done", data: t.agents }));
    expect(updates).toBe(2);
    expect(fact("codex", "update")).toBe("Checking for updates…");

    await emit(() => newer.resolve(updateAvailable("0.162.0", "0.163.0")));
    expect(fact("codex", "update")).toBe("Update available: 0.163.0 (installed: 0.162.0).");
    expect(cardOf("codex")?.querySelector('[data-action="update"]')?.textContent).toBe("Update to 0.163.0");
  });

  it("saves a picked model only on Use this model and shows whether it was saved", async () => {
    const save = deferred<AgentMaintenanceResult>();
    const t = await loaded(syntheticAgentList, (req) => {
      if (req.action === "list-models") return { state: "ready", models: [{ id: "provider/model-large" }, { id: "provider/model-small" }], current_model: "provider/model-small" };
      if (req.action === "use-model") return save.promise;
      return { state: "up-to-date" };
    });
    await openCard("codex");
    await click(button("Show models"));
    const picker = cardOf("codex")!.querySelector<HTMLSelectElement>("select")!;
    const use = button("Use this model");
    // The current model is picked, so there is nothing to save yet.
    expect(use.getAttribute("aria-disabled")).toBe("true");
    await click(use);
    expect(t.maintenanceRequests.some((req) => req.action === "use-model")).toBe(false);

    await emit(() => {
      picker.value = "provider/model-large";
      picker.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(t.maintenanceRequests.some((req) => req.action === "use-model")).toBe(false);
    expect(use.className).toBe("agent-primary");
    await click(use);
    expect(t.maintenanceRequests.at(-1)).toEqual({ agent: "codex", action: "use-model", model: "provider/model-large" });
    expect(fact("codex", "current-model")).toBe("Current model: provider/model-small");
    await emit(() => save.resolve({ state: "done", current_model: "provider/model-large" }));
    expect(cardOf("codex")?.querySelector(".model-choice [role=status]")?.textContent).toBe("Saved provider/model-large in Codex's user settings.");
    expect(fact("codex", "current-model")).toBe("Current model: provider/model-large");
  });

  it("says when the model cannot be saved, without claiming it was", async () => {
    await loaded(syntheticAgentList, (req) => {
      if (req.action === "list-models") return { state: "ready", models: [{ id: "provider/model-large" }] };
      if (req.action === "use-model") return { state: "unavailable", reason: "model-write-unavailable" };
      return { state: "up-to-date" };
    });
    await openCard("opencode");
    await click(button("Show models"));
    expect(fact("opencode", "current-model")).toBe("OpenCode did not report a current model.");
    const picker = cardOf("opencode")!.querySelector<HTMLSelectElement>("select")!;
    expect(picker.value).toBe("");
    await emit(() => {
      picker.value = "provider/model-large";
      picker.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await click(button("Use this model"));
    expect(cardOf("opencode")?.querySelector(".model-choice [role=status]")?.textContent)
      .toBe("This agent has no supported setting OAH can save a model to.");
    expect(fact("opencode", "current-model")).toBe("OpenCode did not report a current model.");
  });

  it("shows the reported models when the agent cannot save a default", async () => {
    const transport = await loaded(syntheticAgentList, (req) =>
      req.action === "list-models"
        ? { state: "ready", models: [{ id: "provider/model-large" }], model_configurable: false }
        : { state: "up-to-date" },
    );
    await openCard("opencode");
    await click(button("Show models"));
    const card = cardOf("opencode")!;
    expect(card.querySelector("label[for]")?.textContent).toBe("Models reported by OpenCode");
    expect(card.querySelector("option[value='provider/model-large']")).not.toBeNull();
    expect(Array.from(card.querySelectorAll("button")).some((node) => node.textContent === "Use this model")).toBe(false);
    expect(transport.maintenanceRequests.some((req) => req.action === "use-model")).toBe(false);
  });

  it("drops an answer for an older request and never puts one agent's answer on another card", async () => {
    const answers = new Map<string, ReturnType<typeof deferred<AgentMaintenanceResult>>[]>();
    const t = await loaded(syntheticAgentList, (req) => {
      const pending = deferred<AgentMaintenanceResult>();
      answers.set(req.agent, [...(answers.get(req.agent) ?? []), pending]);
      return pending.promise;
    });
    await openCard("claude");
    expect(fact("claude", "update")).toBe("Checking for updates…");
    await openCard("codex");
    // Claude Code's answer arrives while Codex is open: it stays Claude Code's.
    await emit(() => answers.get("claude")![0]!.resolve(updateAvailable("2.1.332", "2.1.340")));
    expect(fact("codex", "update")).toBe("Checking for updates…");
    expect(cardOf("codex")?.textContent).not.toContain("2.1.340");
    await emit(() => answers.get("codex")![0]!.resolve({ state: "up-to-date", current_version: "0.163.0" }));
    expect(fact("codex", "update")).toBe("Up to date (0.163.0).");

    // Check again asks once; a second press while it runs sends nothing.
    await click(button("Check again"));
    expect(button("Check again").disabled).toBe(true);
    await click(button("Check again"));
    expect(answers.get("codex")).toHaveLength(2);
    await emit(() => answers.get("codex")![1]!.resolve(updateAvailable("0.163.0", "0.170.0")));
    expect(fact("codex", "update")).toBe("Update available: 0.170.0 (installed: 0.163.0).");

    await openCard("claude");
    expect(fact("claude", "update")).toBe("Update available: 2.1.340 (installed: 2.1.332).");
    expect(t.maintenanceRequests.filter((req) => req.agent === "claude")).toHaveLength(1);
  });

  it("shows bounded reasons and codes, never core's raw text, for refused or unknown answers", async () => {
    await loaded(syntheticAgentList, (req) => {
      if (req.agent === "gemini") throw { code: "OAH_AGENT_MAINTENANCE", message: "stderr: secret token=abc", hint: null };
      return { state: "failed", reason: "brand-new-reason" as never };
    });
    await openCard("gemini");
    expect(fact("gemini", "update")).toBe("The request did not finish (OAH_AGENT_MAINTENANCE).");
    expect(cardOf("gemini")?.textContent).not.toContain("secret");
    await openCard("codex");
    expect(fact("codex", "update")).toBe("The update check did not finish. The request did not finish.");
  });
});

describe("the per-agent answer store", () => {
  it("lets only the newest request of an agent publish, and keeps each agent's answer under that agent", async () => {
    const t = createFakeTransport();
    const pending: ReturnType<typeof deferred<AgentMaintenanceResult>>[] = [];
    t.override.agentMaintenance = () => {
      const next = deferred<AgentMaintenanceResult>();
      pending.push(next);
      return next.promise;
    };
    const store = createAgentWorkStore();
    const older = checkUpdate(store, t, syntheticAgents.codex);
    const newer = checkUpdate(store, t, syntheticAgents.codex);
    const other = checkUpdate(store, t, syntheticAgents.claude);
    const offered = updateAvailable("0.163.0", "0.170.0");
    pending[1]!.resolve(offered);
    await newer;
    pending[0]!.resolve({ state: "up-to-date" });
    expect(await older).toBeNull();
    pending[2]!.resolve({ state: "up-to-date", current_version: "2.1.332" });
    await other;
    const codex = store.get("codex").update;
    expect(codex.status === "answered" && codex.value).toEqual(offered);
    const claude = store.get("claude").update;
    expect(claude.status === "answered" && claude.value).toEqual({ state: "up-to-date", current_version: "2.1.332" });
    expect(t.maintenanceRequests).toEqual([
      { agent: "codex", action: "check-update" }, { agent: "codex", action: "check-update" }, { agent: "claude", action: "check-update" },
    ]);
  });
});

describe("the synthetic machine end to end", () => {
  it("installs a missing agent, finds it again and offers its models, through the normal app transport", async () => {
    const t = createSyntheticTransport({ opened: true });
    await mount(<App transport={t} />);
    await flush();
    await openCard("copilot");
    await click(cardOf("copilot")!.querySelector<HTMLButtonElement>('[data-action="install"]')!);
    await flush();
    expect(cardOf("copilot")?.querySelector(".agent-install")?.textContent).toBe("Installed");
    expect(fact("copilot", "operation")).toBe("The installer finished. A new check found Copilot CLI on this computer: 1.0.0.");
    expect(cardOf("copilot")?.querySelectorAll("select option")).toHaveLength(3);
    expect(document.querySelector('section.roster .roster-list [data-agent="copilot"]')).not.toBeNull();
  });
});
