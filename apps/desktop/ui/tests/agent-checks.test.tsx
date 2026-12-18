// 한국어: 에이전트 기능 확인·설치·업데이트·모델 선택 테스트 — 일곱 에이전트가 각자 확인을 요청하고, 결과는 그 행 옆에만 보이며, 설치·업데이트·모델 저장은 누를 때만 그 에이전트에 대해 요청됨을 가짜 전송 계층으로 확인한다 (네이티브 통합 아님).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { AgentId, AgentMaintenanceReq, AgentMaintenanceResult, AgentStatusDto, Capabilities, TaskEvent } from "../src/contract";
import { button, click, emit, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleProject, type FakeTransport } from "./support/fakeTransport";
import { syntheticAgentList, syntheticAgents, syntheticCapabilityResults } from "./support/synthetic";
import { createSyntheticTransport } from "./support/syntheticTransport";
import { checkUpdate, createAgentWorkStore, installationKey, installOrUpdate, observeInstallation, runAutomaticChecks, runCapabilityChecks } from "../src/agentWork";

afterEach(async () => {
  await unmount();
});

const KEYS: Array<keyof Capabilities> = [
  "detect", "sign_in", "skills_link", "native_switch", "model_read", "model_write", "hook_prompt", "pack_update",
];
const IDS: AgentId[] = ["claude", "codex", "gemini", "copilot", "opencode", "antigravity", "cursor", "grok"];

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
  it("lets all eight agents reach the check of every row, and a check names only that agent", async () => {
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
    expect(new Set(t.maintenanceRequests.map((req) => req.agent))).toEqual(new Set(["claude", "codex", "gemini", "opencode", "antigravity", "grok"]));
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
    const started = t.probeRequests.length;
    await click(rowButton("claude", "detect"));
    expect(t.probeRequests).toHaveLength(started);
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
    expect(statusWords(cardOf("gemini"))).toBe("Unverifiable");
    expect(fact("gemini", "sign-in")).toBe(rowResult("gemini", "sign_in")?.textContent);

    await openCard("opencode");
    expect(statusWords(cardOf("opencode"))).toBe("Provider connections: check needed");
    expect(statusWords(document.querySelector('.roster-item[data-agent="opencode"]'))).toBe("Provider connections: check needed");
    await click(rowButton("opencode", "sign_in"));
    await answerChecks(t, "opencode");
    expect(rowResult("opencode", "sign_in")?.textContent)
      .toBe("Cannot be checked here. Provider connections were found. Provider credentials or environment connections are not a live sign-in.");
    expect(statusWords(cardOf("opencode"))).toBe("Provider connections found");
    expect(statusWords(document.querySelector('.roster-item[data-agent="opencode"]'))).toBe("Provider connections found");
    expect(row("opencode", "sign_in")?.getAttribute("data-state")).toBe("unknown");

    // Distinct single-row fallbacks for zero connections and failed reads, leaving counts to details checks.
    for (const [result, badge] of [
      [{ state: "unavailable", reason: "no-saved-connections" }, "No provider connections"],
      [{ state: "failed", reason: "sign-in-failed" }, "Provider connection check failed"],
    ] as const) {
      await click(rowButton("opencode", "sign_in"));
      await emit(() => t.emitProbe({
        event: "done",
        data: [{ ...syntheticAgents.opencode, checked_at: "2026-11-30T09:11:00Z", capability_results: { sign_in: result } }],
      }));
      expect(statusWords(cardOf("opencode"))).toBe(badge);
      expect(statusWords(document.querySelector('.roster-item[data-agent="opencode"]'))).toBe(badge);
    }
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

describe("a check that ends after the installation changed", () => {
  const at = "2026-11-30T09:20:00Z";
  const v2: AgentStatusDto = { ...syntheticAgents.claude, version: "2.1.340 (Claude Code)", checked_at: at };
  const passed = (agent: AgentStatusDto, key: keyof Capabilities): TaskEvent<AgentStatusDto[]> => ({
    event: "done",
    data: [{ ...agent, capability_results: { [key]: syntheticCapabilityResults.claude[key] } }],
  });

  /** A store and a transport whose probe answers the test delivers, one callback per probe in the order started. */
  function controlled() {
    const t = createFakeTransport();
    const probes: Array<(event: TaskEvent<AgentStatusDto[]>) => void> = [];
    t.override.startAgentsProbe = async (_req, onEvent) => {
      probes.push(onEvent);
      return `probe-${probes.length}`;
    };
    t.override.agentMaintenance = async (req) => req.action === "update"
      ? { state: "done", current_version: "2.1.340" }
      : { state: "ready", models: [] };
    return { t, probes, store: createAgentWorkStore() };
  }

  const update = (store: ReturnType<typeof createAgentWorkStore>, t: FakeTransport) =>
    installOrUpdate(store, t, { agent: "claude", action: "update", update_offer: "offer-2.1.340" }, () => {});

  it("cannot replace or clear the newer installation's evidence, or reload for it", async () => {
    const { t, probes, store } = controlled();
    let reloads = 0;
    await runCapabilityChecks(store, t, "claude", ["model_read"], () => { reloads += 1; });
    await update(store, t);
    probes[1]!({ event: "done", data: [v2] }); // The sign-in check that finds the new installation.
    await runCapabilityChecks(store, t, "claude", ["skills_link"], () => {});
    probes[2]!(passed(v2, "skills_link"));
    const newer = store.get("claude");
    expect(newer.checksFor).toBe(installationKey(v2));
    expect(newer.checks.skills_link?.status).toBe("answered");

    probes[0]!(passed(syntheticAgents.claude, "model_read"));
    expect(store.get("claude")).toEqual(newer);
    expect(reloads).toBe(0);
  });

  it("does not reload for a replaced automatic check", async () => {
    const { t, probes, store } = controlled();
    let reloads = 0;
    runAutomaticChecks(store, t, [syntheticAgents.claude], () => { reloads += 1; });
    await update(store, t);
    const replaced = store.get("claude");
    expect(replaced.replaced).toHaveLength(1);
    probes[0]!(passed(syntheticAgents.claude, "skills_link"));
    // Only the note that core has ended the replaced check goes; its answer changes nothing.
    expect(store.get("claude")).toEqual({ ...replaced, replaced: [] });
    expect(reloads).toBe(0);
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


describe("verified-state continuity", () => {
  const AUTOMATIC: Array<keyof Capabilities> = ["skills_link", "native_switch", "model_read", "model_write", "hook_prompt", "pack_update"];
  const automaticOf = (t: FakeTransport, id: AgentId) =>
    t.probeRequests.filter((req) => req.agents?.length === 1 && req.agents[0] === id && req.focus === false && req.sign_in === undefined);
  const support = (id: string, key: keyof Capabilities) => row(id, key)?.querySelector("td")?.textContent;
  const summaryOf = (id: string) => cardOf(id)?.querySelector(".capability-details summary")?.textContent;
  const withResults = (agent: AgentStatusDto, results: AgentStatusDto["capability_results"]): AgentStatusDto => ({ ...agent, capability_results: results });

  it("calls a passed local check confirmed on this computer, names its kind of evidence, and keeps failed and unavailable apart", async () => {
    const t = await loaded();
    await openCard("claude");
    expect(automaticOf(t, "claude")).toEqual([{ agents: ["claude"], focus: false, capability_checks: AUTOMATIC }]);
    await emit(() => t.emitProbe({
      event: "done",
      data: [withResults({ ...syntheticAgents.claude, checked_at: "2026-11-30T09:10:00Z" }, {
        skills_link: { state: "verified", reason: "links-healthy" },
        native_switch: { state: "failed", reason: "invalid-configuration" },
        model_read: { state: "verified", reason: "settings-verified" },
        model_write: { state: "verified", reason: "model-settings-valid" },
        hook_prompt: { state: "unavailable", reason: "no-configuration" },
        pack_update: { state: "verified", reason: "update-command-found" },
      })],
    }));
    // Core has no record for these rows; a passed check here is shown as confirmed on this computer, not as verified.
    for (const key of ["skills_link", "model_read", "model_write", "pack_update"] as const) {
      expect(row("claude", key)?.getAttribute("data-recorded"), key).toBe("unknown");
      expect(row("claude", key)?.getAttribute("data-state"), key).toBe("confirmed-here");
      expect(support("claude", key), key).toBe("Confirmed on this computer");
    }
    // A read, a recognised command and valid settings each say what they are; a change was never made.
    expect(rowResult("claude", "model_read")?.textContent)
      .toBe("Check passed. The settings that were checked could be read and are valid. Local read.");
    expect(rowResult("claude", "pack_update")?.textContent).toBe(
      "Check passed. This version lists a plug-in update command. Recognised command.",
    );
    expect(rowResult("claude", "model_write")?.textContent).toBe(
      "Check passed. OAH checked the settings needed to prepare a model change. Valid settings.",
    );
    expect(rowResult("claude", "pack_update")?.getAttribute("data-proof")).toBe("update-command-found");
    // A failed check and an unavailable one keep their own reasons and raise nothing.
    expect(rowResult("claude", "native_switch")?.textContent).toBe("Check did not pass. The agent's settings file could not be understood.");
    expect(rowResult("claude", "hook_prompt")?.textContent).toBe("Cannot be checked here. The setting for this feature was not found.");
    expect(row("claude", "native_switch")?.getAttribute("data-state")).toBe("unknown");
    expect(row("claude", "hook_prompt")?.getAttribute("data-state")).toBe("unknown");
    expect(support("claude", "native_switch")).toBe("Not verified");
    expect(summaryOf("claude")).toBe("What OAH can do with Claude Code: 2 of 8 verified, 4 more confirmed on this computer");
    expect(cardOf("claude")?.querySelector(".capability-legend")?.textContent)
      .toContain("A read-only check on this computer confirmed a readable file or setting, valid settings, or a listed command.");
  });

  it("loads listed results without a new check, and keeps them across a rescan and a project change", async () => {
    // The session already holds this installation's results: opening the card reads them and starts no check.
    const held = syntheticAgentList.map((agent) => agent.id === "claude"
      ? withResults(agent, Object.fromEntries(AUTOMATIC.map((key) => [key, syntheticCapabilityResults.claude[key]])))
      : agent);
    const t = await loaded(held);
    await openCard("claude");
    expect(automaticOf(t, "claude")).toEqual([]);
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    // The person checks one row again in this window.
    await click(rowButton("claude", "skills_link"));
    await answerChecks(t, "claude", held, "2026-11-30T09:10:00Z");
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    const verified = rowResult("claude", "skills_link")?.textContent;
    // A rescan whose answer leaves the results out does not take that pass away, and starts no automatic check.
    await click(button("↻ Rescan agents"));
    t.agents = syntheticAgentList.map((agent) => ({ ...agent, checked_at: "2026-11-30T09:15:00Z" }));
    expect(t.agents.every((agent) => agent.capability_results?.skills_link === undefined)).toBe(true);
    await emit(() => t.emitProbe({ event: "done", data: t.agents }));
    expect(automaticOf(t, "claude")).toHaveLength(1);
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    expect(rowResult("claude", "skills_link")?.textContent).toBe(verified);
    // Another project is opened: agent evidence is not about a project, so nothing changes.
    t.override.projectOpenDialog = async () => ({ ...sampleProject, id: "second-project", root: "/example/second" });
    await click(document.getElementById("project-open")!);
    // The first project leads into its first setup; the card reads the same evidence when opened again.
    await openCard("claude");
    expect(automaticOf(t, "claude")).toHaveLength(1);
    expect(rowResult("claude", "skills_link")?.textContent).toBe(verified);
    // A later result the list does carry for the row speaks for it.
    t.agents = t.agents.map((agent) => agent.id === "claude"
      ? withResults({ ...agent, checked_at: "2026-11-30T09:16:00Z" }, { skills_link: { state: "failed", reason: "invalid-configuration" } })
      : agent);
    await emit(() => t.emitAgentsChanged({ agents: ["claude"] }));
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("failed");
  });

  it("checks a changed installation again by itself and never shows the old installation's pass for it", async () => {
    const t = await loaded();
    await openCard("claude");
    await answerChecks(t, "claude");
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    // A scan finds another version: core cleared the old results, and the window checks the new one.
    const moved: AgentStatusDto = { ...syntheticAgents.claude, version: "2.1.340 (Claude Code)", checked_at: "2026-11-30T09:10:00Z" };
    t.agents = syntheticAgentList.map((agent) => (agent.id === "claude" ? moved : agent));
    await emit(() => t.emitAgentsChanged({ agents: ["claude"] }));
    expect(automaticOf(t, "claude")).toHaveLength(2);
    for (const key of AUTOMATIC) expect(rowResult("claude", key)?.textContent, key).toBe("Checking…");
    await answerChecks(t, "claude", t.agents, "2026-11-30T09:11:00Z");
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
  });

  it("after an update shows its rows as being checked again, then checks every automatic row of the new version", async () => {
    let updated = false;
    const t = await loaded(syntheticAgentList, (req) => {
      if (req.action === "check-update") return updated ? { state: "up-to-date", current_version: "2.1.340" } : updateAvailable("2.1.332", "2.1.340");
      if (req.action === "update") {
        updated = true;
        return { state: "done", current_version: "2.1.340" };
      }
      return { state: "ready", models: [{ id: "provider/model-large" }], current_model: "provider/model-large" };
    });
    await openCard("claude");
    await answerChecks(t, "claude");
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    await click(cardOf("claude")!.querySelector<HTMLButtonElement>('[data-action="update"]')!);
    expect(t.probeRequests.at(-1)).toEqual({ agents: ["claude"], focus: false, sign_in: true, capability_checks: ["sign_in"] });
    // While the new installation is being found, the replaced one's results are not shown as this one's.
    for (const key of AUTOMATIC) expect(rowResult("claude", key)?.textContent, key).toBe("Checking…");
    const found: AgentStatusDto = { ...syntheticAgents.claude, version: "2.1.340 (Claude Code)", checked_at: "2026-11-30T09:12:00Z" };
    t.agents = syntheticAgentList.map((agent) => (agent.id === "claude" ? found : agent));
    await emit(() => t.emitProbe({ event: "done", data: [found] }));
    await flush();
    expect(automaticOf(t, "claude")).toHaveLength(2);
    expect(automaticOf(t, "claude").at(-1)).toEqual({ agents: ["claude"], focus: false, capability_checks: AUTOMATIC });
    await answerChecks(t, "claude", t.agents, "2026-11-30T09:13:00Z");
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    expect(rowResult("claude", "model_read")?.getAttribute("data-result")).toBe("verified");
  });

  it("leaves the rows to the Check buttons when the automatic check cannot run, without trying again by itself", async () => {
    const t = await loaded();
    t.override.startAgentsProbe = async (req) => {
      if (req.capability_checks && req.agents?.[0] === "claude" && req.capability_checks.length > 1) {
        throw { code: "OAH_TASK_BUSY", message: "An agents probe is already running.", hint: null };
      }
      return "explicit";
    };
    await openCard("claude");
    expect(automaticOf(t, "claude")).toHaveLength(1);
    expect(rowResult("claude", "skills_link")).toBeNull();
    expect(rowButton("claude", "skills_link").textContent).toBe("Check");
    await emit(() => t.emitAgentsChanged({ agents: ["claude"] }));
    expect(automaticOf(t, "claude")).toHaveLength(1);
    // A person's check still runs.
    await click(rowButton("claude", "skills_link"));
    expect(t.probeRequests.at(-1)).toEqual({ agents: ["claude"], focus: false, capability_checks: ["skills_link"] });
  });
});

describe("an observed removal", () => {
  const AUTOMATIC: Array<keyof Capabilities> = ["skills_link", "native_switch", "model_read", "model_write", "hook_prompt", "pack_update"];
  const claude = syntheticAgents.claude;
  const absent: AgentStatusDto = { ...claude, installed: false, status: "missing", version: null, source: null };
  const listWith = (agent: AgentStatusDto, at: string) =>
    syntheticAgentList.map((item) => (item.id === "claude" ? { ...agent, checked_at: at } : item));
  const automaticOf = (t: FakeTransport) =>
    t.probeRequests.filter((req) => req.agents?.join() === "claude" && req.focus === false && (req.capability_checks?.length ?? 0) > 1);
  const passed = (key: keyof Capabilities): TaskEvent<AgentStatusDto[]> => ({
    event: "done",
    data: [{ ...claude, capability_results: { [key]: syntheticCapabilityResults.claude[key] } }],
  });
  const list = async (t: FakeTransport, next: AgentStatusDto[]) => {
    t.agents = next;
    await emit(() => t.emitAgentsChanged({ agents: ["claude"] }));
  };
  /** Keeps every probe's callback, so a test can deliver an old probe's answer late. */
  function capture(t: FakeTransport) {
    const probes: Array<(event: TaskEvent<AgentStatusDto[]>) => void> = [];
    t.override.startAgentsProbe = async (req, onEvent) => {
      probes.push(onEvent);
      return `probe-${probes.length}`;
    };
    return probes;
  }

  it("drops a hidden card's results when a rescan finds its agent missing, and checks the returned installation again", async () => {
    const t = await loaded();
    await openCard("claude");
    await answerChecks(t, "claude");
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    await openCard("codex");
    // Two rescans while another card is shown: the first finds Claude Code gone, the second finds it where it was.
    for (const next of [listWith(absent, "2026-11-30T09:20:00Z"), listWith(claude, "2026-11-30T09:25:00Z")]) {
      await click(button("↻ Rescan agents"));
      t.agents = next;
      await emit(() => t.emitProbe({ event: "done", data: next }));
    }
    expect(automaticOf(t)).toHaveLength(1);
    await openCard("claude");
    expect(automaticOf(t)).toHaveLength(2);
    expect(automaticOf(t).at(-1)).toEqual({ agents: ["claude"], focus: false, capability_checks: AUTOMATIC });
    for (const key of AUTOMATIC) expect(rowResult("claude", key)?.textContent, key).toBe("Checking…");
    await answerChecks(t, "claude", t.agents, "2026-11-30T09:26:00Z");
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
  });

  it("refuses the answers of checks that were in flight when the agent was found missing", async () => {
    const t = await loaded();
    const probes = capture(t);
    await openCard("claude"); // The automatic check.
    await click(rowButton("claude", "skills_link")); // A person's check beside it.
    expect(probes).toHaveLength(2);
    await openCard("codex");
    await list(t, listWith(absent, "2026-11-30T09:20:00Z"));
    const reads = t.calls.filter((call) => call === "agents_list").length;
    await emit(() => {
      probes[0]!(passed("model_read"));
      probes[1]!(passed("skills_link"));
    });
    expect(t.calls.filter((call) => call === "agents_list")).toHaveLength(reads);
    await list(t, listWith(claude, "2026-11-30T09:25:00Z"));
    await openCard("claude");
    expect(automaticOf(t)).toHaveLength(2);
    expect(rowResult("claude", "skills_link")?.textContent).toBe("Checking…");
    expect(rowResult("claude", "model_read")?.textContent).toBe("Checking…");
  });

  for (const [change, moved] of [
    ["version", { ...claude, version: "2.1.340 (Claude Code)" }],
    ["place", { ...claude, source: "~/elsewhere/claude" }],
  ] as const) {
    it(`releases the checks in flight on an installation a list shows at another ${change}`, async () => {
      const t = await loaded();
      const probes = capture(t);
      await openCard("claude"); // The automatic check.
      await click(rowButton("claude", "skills_link")); // A person's check beside it.
      await list(t, listWith(moved, "2026-11-30T09:20:00Z"));
      // The new installation gets its own check, and the person can ask again.
      expect(automaticOf(t)).toHaveLength(2);
      expect(rowButton("claude", "skills_link").disabled).toBe(false);
      const reads = t.calls.filter((call) => call === "agents_list").length;
      await emit(() => {
        probes[0]!(passed("model_read"));
        probes[1]!(passed("skills_link"));
      });
      expect(t.calls.filter((call) => call === "agents_list")).toHaveLength(reads);
      expect(rowResult("claude", "skills_link")?.textContent).toBe("Checking…");
      expect(rowResult("claude", "model_read")?.textContent).toBe("Checking…");
    });
  }

  it("takes a check's own answer that the agent is missing as the same observation", async () => {
    const t = createFakeTransport();
    const probes = capture(t);
    const store = createAgentWorkStore();
    let reloads = 0;
    const reload = () => { reloads += 1; };
    runAutomaticChecks(store, t, [claude], reload);
    probes[0]!(passed("skills_link"));
    await runCapabilityChecks(store, t, "claude", ["model_read"], reload);
    probes[1]!({ event: "done", data: [absent] });
    // Only the answer about the absence itself is left; what the installation showed is gone.
    expect(Object.keys(store.get("claude").checks)).toEqual(["model_read"]);
    expect(store.get("claude").checksFor).toBe(installationKey(absent));
    expect(reloads).toBe(2);
    // The list read before that answer starts nothing; a list that shows the agent again does.
    runAutomaticChecks(store, t, [claude], reload);
    expect(probes).toHaveLength(2);
    observeInstallation(store, claude);
    runAutomaticChecks(store, t, [claude], reload);
    expect(probes).toHaveLength(3);
  });

  it("observes a removal listed while another page is shown", async () => {
    const t = await loaded();
    await openCard("claude");
    await answerChecks(t, "claude");
    await click(document.querySelector<HTMLButtonElement>('[data-page="settings"]')!);
    expect(cardOf("claude")).toBeNull();
    await list(t, listWith(absent, "2026-11-30T09:20:00Z"));
    await list(t, listWith(claude, "2026-11-30T09:25:00Z"));
    expect(automaticOf(t)).toHaveLength(1);
    await openCard("claude");
    expect(automaticOf(t)).toHaveLength(2);
    expect(rowResult("claude", "skills_link")?.textContent).toBe("Checking…");
  });

  it("keeps what a person's check found on a new installation while the list still shows the old one", async () => {
    const t = await loaded();
    await openCard("claude");
    await answerChecks(t, "claude");
    const next = deferred<AgentStatusDto[]>();
    t.override.agentsList = () => next.promise;
    await click(rowButton("claude", "skills_link"));
    const moved: AgentStatusDto = {
      ...claude, version: "2.1.340 (Claude Code)", checked_at: "2026-11-30T09:20:00Z",
      capability_results: { skills_link: syntheticCapabilityResults.claude.skills_link },
    };
    await emit(() => t.emitProbe({ event: "done", data: [moved] }));
    // Showing another card and coming back runs the effects again on the list read before that answer.
    await openCard("codex");
    await openCard("claude");
    expect(automaticOf(t)).toHaveLength(1);
    next.resolve(listWith(moved, moved.checked_at));
    await flush();
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    expect(automaticOf(t)).toHaveLength(2);
    expect(automaticOf(t).at(-1)!.capability_checks).toEqual(AUTOMATIC.filter((key) => key !== "skills_link"));
  });

  const updating = (action: () => AgentMaintenanceResult | Promise<AgentMaintenanceResult>) => (req: AgentMaintenanceReq) => {
    if (req.action === "check-update") return updateAvailable("2.1.332", "2.1.340");
    if (req.action === "update") return action();
    return { state: "ready" as const, models: [{ id: "provider/model-large" }], current_model: "provider/model-large" };
  };
  const updated: AgentStatusDto = { ...claude, version: "2.1.340 (Claude Code)", checked_at: "2026-11-30T09:20:00Z" };
  const startUpdate = () => click(cardOf("claude")!.querySelector<HTMLButtonElement>('[data-action="update"]')!);

  it("waits for the list that shows a verified update before checking it, whatever is clicked meanwhile", async () => {
    const t = await loaded(syntheticAgentList, updating(() => ({ state: "done", current_version: "2.1.340" })));
    await openCard("claude");
    await answerChecks(t, "claude");
    await startUpdate();
    const next = deferred<AgentStatusDto[]>();
    t.override.agentsList = () => next.promise;
    await emit(() => t.emitProbe({ event: "done", data: [updated] }));
    await openCard("codex");
    await openCard("claude");
    expect(automaticOf(t)).toHaveLength(1);
    for (const key of AUTOMATIC) expect(rowResult("claude", key)?.textContent, key).toBe("Checking…");
    next.resolve(listWith(updated, updated.checked_at));
    await flush();
    expect(automaticOf(t)).toHaveLength(2);
    expect(automaticOf(t).at(-1)).toEqual({ agents: ["claude"], focus: false, capability_checks: AUTOMATIC });
  });

  it("learns nothing from a list that leaves the agent out", async () => {
    const t = await loaded();
    await openCard("claude");
    await answerChecks(t, "claude");
    await list(t, syntheticAgentList.filter((agent) => agent.id !== "claude"));
    await list(t, listWith(claude, "2026-11-30T09:25:00Z"));
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    expect(automaticOf(t)).toHaveLength(1);
  });

  it("keeps a person's answer about a missing agent while it stays missing", async () => {
    const t = await loaded(listWith(absent, "2026-11-30T09:00:00Z"));
    await openCard("claude");
    await click(rowButton("claude", "skills_link"));
    await emit(() => t.emitProbe({
      event: "done",
      data: [{ ...absent, capability_results: { skills_link: { state: "unavailable", reason: "no-configuration" } } }],
    }));
    await list(t, listWith(absent, "2026-11-30T09:20:00Z"));
    expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("unavailable");
  });

  for (const [change, next] of [
    ["missing", absent],
    ["at another version", { ...claude, version: "2.1.340 (Claude Code)", status: "sign-in-unknown", sign_in: "unknown" }],
  ] as const) {
    it(`shows the agent ${change} everywhere when a check finds it so and the list re-read fails`, async () => {
      const t = await loaded();
      const rail = () => document.querySelector(`.roster-item[data-agent="claude"]`);
      const signedIn = "Signed in. A live check on this computer confirmed it.";
      await openCard("claude");
      await answerChecks(t, "claude");
      const results = { skills_link: syntheticCapabilityResults.claude.skills_link };
      await list(t, listWith({ ...claude, capability_results: results }, "2026-11-30T09:15:00Z"));
      // Before: the rail and the card name a signed-in installation with a confirmed row.
      const railBefore = rail()?.textContent;
      expect(rail()?.className).not.toContain("not-installed");
      expect(cardOf("claude")?.querySelector(".agent-install")?.textContent).toBe("Installed");
      expect(cardOf("claude")?.textContent).toContain(signedIn);
      expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
      const automaticBefore = automaticOf(t).length;
      t.override.agentsList = async () => {
        throw { code: "OAH_FILE_IO", message: "The session could not be read.", hint: null };
      };
      await click(rowButton("claude", "model_read"));
      await emit(() => t.emitProbe({ event: "done", data: [{ ...next, checked_at: "2026-11-30T09:20:00Z" }] }));
      await flush();
      // After: the rail, the card header and the rows all describe what the check found.
      const card = cardOf("claude")!;
      expect(card.textContent).not.toContain(signedIn);
      expect(card.textContent).not.toContain(claude.version!);
      expect(rail()?.textContent).not.toBe(railBefore);
      expect(row("claude", "skills_link")?.getAttribute("data-state")).not.toBe("confirmed-here");
      expect(rowResult("claude", "skills_link")?.getAttribute("data-result") ?? null).not.toBe("verified");
      expect(rowResult("claude", "model_read")?.textContent).toBe("The check finished without a result for this row.");
      if (next.installed) {
        expect(card.querySelector(".agent-install")?.textContent).toBe("Installed");
        expect(card.textContent).toContain(next.version!);
      } else {
        expect(rail()?.className).toContain("not-installed");
        expect(card.querySelector(".agent-install")?.textContent).toBe("Not installed");
      }
      // No check runs for the agent, and no row says one does; the automatic check waits for a list read.
      expect(automaticOf(t)).toHaveLength(automaticBefore);
      expect(card.textContent).not.toContain("Checking…");
      // A list that settles later speaks for the installation it shows.
      t.override.agentsList = undefined;
      await list(t, listWith({ ...next, capability_results: results }, "2026-11-30T09:25:00Z"));
      expect(rowResult("claude", "skills_link")?.getAttribute("data-result")).toBe("verified");
    });
  }

  for (const order of ["after", "before"] as const) {
    it(`checks a new installation once the check it replaced ends ${order} the new one is refused as busy`, async () => {
      const t = await loaded();
      const probes: Array<(event: TaskEvent<AgentStatusDto[]>) => void> = [];
      t.override.startAgentsProbe = async (req, onEvent) => {
        probes.push(onEvent);
        // Core still runs the replaced automatic check under the same task key.
        if (probes.length === 2) {
          if (order === "before") probes[0]!(passed("model_read"));
          throw { code: "OAH_TASK_BUSY", message: "An agents probe is already running.", hint: null };
        }
        return `probe-${probes.length}`;
      };
      await openCard("claude");
      const moved: AgentStatusDto = { ...claude, version: "2.1.340 (Claude Code)" };
      await list(t, listWith(moved, "2026-11-30T09:20:00Z"));
      if (order === "after") {
        expect(automaticOf(t)).toHaveLength(2);
        // A list that settles while the replaced check still runs starts nothing.
        await emit(() => t.emitAgentsChanged({ agents: ["claude"] }));
        expect(automaticOf(t)).toHaveLength(2);
        await emit(() => probes[0]!(passed("model_read")));
      }
      await flush();
      expect(automaticOf(t)).toHaveLength(3);
      expect(automaticOf(t).at(-1)).toEqual({ agents: ["claude"], focus: false, capability_checks: AUTOMATIC });
      // Once it runs, nothing more starts by itself for this installation.
      await emit(() => t.emitAgentsChanged({ agents: ["claude"] }));
      expect(automaticOf(t)).toHaveLength(3);
    });
  }
});
