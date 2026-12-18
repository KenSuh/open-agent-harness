// 한국어: 에이전트 목록·읽기 전용 화면·다시 확인·포커스 겹침·구독 수명 테스트 (공유 DTO 표본과 가짜 전송 계층 사용 — 네이티브 통합 아님).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { AgentStatusDto, Capabilities } from "../src/contract";
import { button, byText, click, emit, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleAgents, type FakeTransport } from "./support/fakeTransport";
import { syntheticAgentList, syntheticAgents, syntheticOpenCodeChecked } from "./support/synthetic";

afterEach(async () => {
  await unmount();
});

const { claudeError, codexSignedOut, copilotDocs, cursorMissing } = sampleAgents;
const SAMPLES: AgentStatusDto[] = [claudeError, codexSignedOut, copilotDocs, cursorMissing];

const roster = () => document.querySelector("section.roster");
const rosterText = () => roster()?.textContent ?? "";
const toastText = () => document.querySelector(".toast-stack")?.textContent ?? "";
const rosterButton = (name: string) => {
  const found = Array.from(document.querySelectorAll<HTMLButtonElement>("section.roster button")).find((node) =>
    node.textContent?.startsWith(name),
  );
  if (!found) throw new Error(`roster button not found: ${name}`);
  return found;
};
const reads = (t: FakeTransport) => t.calls.filter((call) => call === "agents_list").length;
/** The state of a roster row or an agent card in words. The symbol beside them is decoration. */
const statusWords = (scope: Element | null | undefined) => scope?.querySelector(".status-words")?.textContent;
const cardOf = (id: string) => document.querySelector(`article.agent-card[data-agent="${id}"]`);
/** One capability row: core's state, OAH's support in words, and what this check found on this computer. */
const capability = (card: Element | null | undefined, key: keyof Capabilities) => {
  const row = card?.querySelector(`[data-capability="${key}"]`);
  return {
    state: row?.getAttribute("data-state"),
    support: row?.querySelector("td")?.textContent,
    found: row?.querySelector(".capability-evidence")?.textContent,
  };
};
/** The cell of a capability this check does not look at: a dash for the eye, words for a screen reader. */
const NOT_LOOKED_AT = "—Not part of this check";

/** Mounts the app and lets its first probe finish with `list` in the cache. */
async function loaded(list: AgentStatusDto[] = SAMPLES) {
  const t = createFakeTransport();
  await mount(<App transport={t} />);
  t.agents = list;
  await emit(() => t.emitProbe({ event: "done", data: list }));
  return t;
}

describe("initial load", () => {
  it("reads the cache, starts one probe with the window-activation request and shows the result", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    expect(t.calls).toEqual(expect.arrayContaining(["agents_list", "start_agents_probe"]));
    expect(t.probeRequests).toEqual([{ sign_in: true, focus: true }]);
    expect(rosterText()).toMatch(/Checking agents…/);

    t.agents = SAMPLES;
    await emit(() => t.emitProbe({ event: "progress", data: { phase: "probe-agents", done: 2, total: 7 } }));
    await emit(() => t.emitProbe({ event: "done", data: SAMPLES }));
    // Each installed agent says its state in words; the symbol only repeats them and is hidden from screen readers.
    const installed = Array.from(document.querySelectorAll("section.roster .roster-list li")).map((li) => [
      li.querySelector(".roster-name")?.textContent,
      statusWords(li),
    ]);
    expect(installed).toEqual([["Claude Code", "Check failed"], ["Codex", "Not signed in"], ["Copilot CLI", "Sign-in unknown"]]);
    // The list keeps its name for screen readers without the visible divider the design does not draw.
    expect(document.querySelector("section.roster .roster-heading")).toBeNull();
    expect(document.querySelector("section.roster .roster-list")?.getAttribute("aria-label")).toBe("Installed (3)");
    // The row shows short words; the full state is its tooltip and stays readable.
    expect(Array.from(document.querySelectorAll("section.roster .roster-list .status-short")).map((node) => node.textContent))
      .toEqual(["Check failed", "Not signed in", "Unknown"]);
    expect(document.querySelector('section.roster .roster-list [data-agent="copilot"] .roster-status')?.getAttribute("title")).toBe("Sign-in unknown");
    expect(document.querySelectorAll("section.roster .sign-in-mark")).toHaveLength(3);
    expect(document.querySelectorAll('section.roster .sign-in-mark:not([aria-hidden="true"])')).toHaveLength(0);
    // The initial check reports through the roster, not a toast.
    expect(toastText()).toBe("");
  });

  it("puts agents that are not installed in a collapsed group with an accessible install link", async () => {
    const t = await loaded();
    const group = document.querySelector<HTMLDetailsElement>("details.not-installed");
    expect(group?.open).toBe(false);
    expect(group?.querySelector("summary")?.textContent).toBe("Not installed (1)");
    expect(group?.textContent).toMatch(/Cursor/);
    const link = group?.querySelector<HTMLAnchorElement>("a.install-url");
    expect(link).not.toBeNull();
    // A short, readable label for the site; the full address stays in the accessible name and the link itself.
    expect(link?.textContent).toBe("Official download page (cursor.com)");
    expect(link?.getAttribute("href")).toBe("https://cursor.com/download");
    // No target="_blank": activation flows through Tauri's native on_navigation allowlist and OS browser handoff.
    expect(link?.getAttribute("target")).toBeNull();
    expect(link?.getAttribute("rel")).toBe("noopener noreferrer");
    expect(link?.getAttribute("aria-label")).toBe("Official download page for Cursor (https://cursor.com/download) — opens in your browser");
    expect(link?.tabIndex).toBe(0);
    expect(rosterText()).not.toMatch(/Cursor.*[✓✕]/);

    // Expanding the group lets a keyboard user focus and activate the link without app-side IPC or view change.
    group!.open = true;
    link!.focus();
    expect(document.activeElement).toBe(link);
    const callsBefore = t.calls.length;
    let reachedNavigationBoundary = false;
    const onDocumentClick = (event: MouseEvent) => {
      reachedNavigationBoundary = !event.defaultPrevented;
      event.preventDefault(); // stop jsdom's unimplemented navigation; Tauri cancels natively in production
    };
    document.addEventListener("click", onDocumentClick);
    try {
      await click(link!);
    } finally {
      document.removeEventListener("click", onDocumentClick);
    }
    expect(reachedNavigationBoundary).toBe(true);
    expect(t.calls.length).toBe(callsBefore);
    expect(document.querySelector("h1")?.textContent).toBe("Home");
  });

  it("waits quietly for agents-changed when the same request is already running (native focus probe)", async () => {
    const t = createFakeTransport();
    t.override.startAgentsProbe = async () => {
      throw { code: "OAH_TASK_BUSY", message: "An agents probe is already running.", hint: null };
    };
    await mount(<App transport={t} />);
    expect(toastText()).toBe("");
    expect(rosterText()).toMatch(/Checking agents…/);
    const before = reads(t);
    t.agents = [codexSignedOut, claudeError];
    await emit(() => t.emitAgentsChanged(sampleAgents.changed));
    expect(reads(t)).toBe(before + 1);
    expect(rosterText()).not.toMatch(/Checking/);
    expect(rosterText()).toMatch(/Codex/);
  });

  it("says no check has run when the first probe was cancelled before publishing", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    await emit(() => t.emitProbe({ event: "cancelled" }));
    expect(rosterText()).toMatch(/No agent check has run yet\./);
  });

  it("clears the checking status when native completion arrives before the busy response", async () => {
    const t = createFakeTransport();
    const start = deferred<string>();
    t.override.startAgentsProbe = () => start.promise;
    await mount(<App transport={t} />);
    t.agents = [codexSignedOut];
    await emit(() => t.emitAgentsChanged(sampleAgents.changed));
    await emit(() => start.reject({ code: "OAH_TASK_BUSY", message: "busy", hint: null }));
    expect(rosterText()).toMatch(/Codex/);
    expect(rosterText()).not.toMatch(/checking/i);
  });

  it("shows an agents_list error with a working reload", async () => {
    const t = createFakeTransport();
    t.override.agentsList = async () => {
      throw { code: "OAH_FILE_IO", message: "Could not read.", hint: null };
    };
    await mount(<App transport={t} />);
    expect(rosterText()).toMatch(/OAH_FILE_IO: Could not read\./);
    t.override.agentsList = undefined;
    t.agents = SAMPLES;
    await click(button("Reload agents"));
    expect(rosterText()).toMatch(/Codex/);
  });
});

describe("read-only Agents view and navigation", () => {
  it("checks OpenCode details on request and opens Installed filtered to OpenCode", async () => {
    const openCode: AgentStatusDto = {
      ...copilotDocs,
      id: "opencode",
      name: "OpenCode",
      opencode: { checked: false, saved_connections: null, default_model: null },
    };
    const t = await loaded([openCode]);
    t.override.skillsInstalled = async () => [
      { name: "native-skill", engine: "opencode", scope: "user", location: "~/.config/opencode/skills/native-skill" },
      { name: "shared-skill", engine: "claude", compatible_agents: ["opencode"], scope: "user", location: "~/.claude/skills/shared-skill" },
      { name: "other-skill", engine: "codex", scope: "user", location: "~/.codex/skills/other-skill" },
    ];
    await click(rosterButton("OpenCode"));
    const card = byText("h2", "OpenCode")?.closest("article");
    expect(statusWords(card)).toBe("Provider connections: check needed");
    expect(statusWords(rosterButton("OpenCode"))).toBe("Provider connections: check needed");
    expect(card?.querySelector('[data-fact="sign-in"]')?.textContent)
      .toBe("Provider connections have not been checked yet. OpenCode has no live sign-in check.");
    expect(card?.textContent).toContain("This check may start OpenCode’s background service.");
    expect(capability(card, "model_read").found).toBe("On request");
    expect(capability(card, "sign_in").found).toBe("Provider connections: check on request");
    // Opening the card checks by itself only the rows that read this computer. OpenCode's sign-in, default model and
    // plug-in command go through its service, which a read may start, so they stay on request.
    expect(t.probeRequests).toEqual([
      { sign_in: true, focus: true },
      { agents: ["opencode"], focus: false, capability_checks: ["skills_link", "native_switch", "model_write", "hook_prompt"] },
    ]);
    expect(capability(card, "model_write").found).toBeUndefined();
    expect(card?.querySelector('[data-capability="model_write"] .capability-result')?.textContent).toBe("Checking…");
    expect(capability(card, "model_read").found).toBe("On request");
    await emit(() => t.emitProbe({ event: "done", data: [openCode] }));
    expect(card?.querySelector('[data-capability="model_write"] .capability-result')?.textContent)
      .toBe("The check finished without a result for this row.");

    await click(button("Check provider connections"));
    expect(button("Check provider connections").disabled).toBe(true);
    expect(t.probeRequests.at(-1)).toEqual({ agents: ["opencode"], opencode_details: true });
    t.agents = [{
      ...openCode,
      opencode: { checked: true, saved_connections: 4, default_model: "provider/model" },
      capability_results: { sign_in: { state: "unavailable", reason: "saved-connections", revision: 2 } },
    }];
    await emit(() => t.emitProbe({ event: "done", data: t.agents }));

    // Provider connections (credentials or env) are shown with their count and never read as a live sign-in.
    expect(statusWords(card)).toBe("4 provider connections");
    expect(statusWords(rosterButton("OpenCode"))).toBe("4 provider connections");
    expect(card?.querySelector('[data-fact="sign-in"]')?.textContent)
      .toBe("4 provider connections reported. Provider credentials, environment connections, or a default model are not a live sign-in.");
    expect(card?.querySelector('[data-fact="saved-connections"]')?.textContent)
      .toBe("4 provider connections. Provider credentials or environment connections are not a live sign-in.");
    expect(card?.querySelector('[data-capability="sign_in"] .capability-result')?.textContent)
      .toBe("Cannot be checked here. 4 provider connections were found. Provider credentials or environment connections are not a live sign-in.");
    expect(card?.textContent).toMatch(/Default model\s*provider\/model/);
    expect(capability(card, "model_read").found).toBe("provider/model");
    expect(capability(card, "model_write")).toEqual({ state: "unknown", support: "Not verified", found: undefined });
    expect(button("Check provider connections again").disabled).toBe(false);
    expect(t.calls).not.toContain("skills_installed");

    await click(button("View installed skills"));
    expect(button("OpenCode 2").getAttribute("aria-pressed")).toBe("true");
    const skills = () => Array.from(document.querySelectorAll(".installed-list li")).map((row) => row.querySelector("strong")?.textContent);
    expect(skills()).toEqual(["native-skill", "shared-skill"]);
    await click(button("All 3"));
    expect(skills()).toEqual(["native-skill", "shared-skill", "other-skill"]);
  });

  it("opens one agent's detail from its rail row, marks it current, and goes back to all agents", async () => {
    const t = await loaded();
    await click(rosterButton("Codex"));
    expect(document.querySelector("h1")?.textContent).toBe("Agents");
    expect(rosterButton("Codex").getAttribute("aria-current")).toBe("page");
    const cards = Array.from(document.querySelectorAll("article.agent-card"));
    expect(cards).toHaveLength(1);
    const card = cards[0]!;
    expect(card.querySelector("h2")?.textContent).toBe("Codex");
    // Installation and sign-in are two statements.
    expect(card.querySelector(".agent-install")?.textContent).toBe("Installed");
    expect(statusWords(card)).toBe("Not signed in");
    expect(card.querySelector('[data-fact="sign-in"]')?.textContent).toBe("Not signed in. A live check on this computer found no sign-in.");
    expect(card.querySelector("code")?.textContent).toBe("codex login");
    expect(card.textContent).toMatch(/codex-cli 0\.163\.0/);
    // A row the window checks by itself says so until its answer comes; nothing is assumed meanwhile.
    expect(capability(card, "skills_link")).toEqual({ state: "unknown", support: "Not verified", found: undefined });
    expect(card.querySelector('[data-capability="skills_link"] .capability-result')?.textContent).toBe("Checking…");
    expect(capability(card, "detect")).toEqual({ state: "verified", support: "Verified", found: "Found: codex-cli 0.163.0" });
    // One agent on the page: its capability table is open.
    expect(card.querySelector<HTMLDetailsElement>("details.capability-details")?.open).toBe(true);
    // Opening the card changes nothing: the requests are the read-only update check of this agent and one automatic
    // check of the rows that only read this computer (detection and sign-in come from the agent scan itself).
    expect(t.maintenanceRequests).toEqual([{ agent: "codex", action: "check-update" }]);
    expect(t.probeRequests).toEqual([
      { sign_in: true, focus: true },
      { agents: ["codex"], focus: false, capability_checks: ["skills_link", "native_switch", "model_read", "model_write", "hook_prompt", "pack_update"] },
    ]);
    expect(card.querySelectorAll(".capability-check-button")).toHaveLength(8);

    await click(button("← All agents"));
    expect(document.querySelectorAll("article.agent-card")).toHaveLength(4);
    // Several agents on the page: each table is one click away, and its summary already gives the count.
    const tables = Array.from(document.querySelectorAll<HTMLDetailsElement>("details.capability-details"));
    expect(tables.map((table) => table.open)).toEqual([false, false, false, false]);
    expect(tables[1]?.querySelector("summary")?.textContent).toBe("What OAH can do with Codex: 2 of 8 verified");
    expect(rosterButton("Agents").getAttribute("aria-current")).toBe("page");
    expect(rosterButton("Codex").getAttribute("aria-current")).toBeNull();
    await click(button("Find Skills & Plugins"));
    expect(document.querySelector("h1")?.textContent).toBe("Find Skills & Plugins");
    expect(document.querySelector("nav.rail .active")?.textContent).toBe("Find Skills & Plugins");
    expect(roster()?.querySelector('[aria-current="page"]')).toBeNull();
  });

  it("shows a probe problem as the agent's status, not as an app error", async () => {
    await loaded();
    await click(rosterButton("Claude Code"));
    const card = document.querySelector("article.agent-card")!;
    expect(statusWords(card)).toBe("Check failed");
    // The check found the command; it could not finish. Installed stays installed.
    expect(card.querySelector(".agent-install")?.textContent).toBe("Installed");
    expect(card.querySelector('[data-fact="sign-in"]')?.textContent).toBe("Not confirmed. The live check gave no result this time.");
    expect(card.querySelector(".agent-problem")?.textContent).toMatch(/OAH_AGENT_PROBE_FAILED/);
    expect(card.textContent).toMatch(/timed out after 10s/);
    expect(card.textContent).toMatch(/Run the agent's command in a terminal/);
    expect(document.querySelector('[role="alert"]')).toBeNull();
  });

  it("shows the neutral note for sign-in-unknown, plain text for a non-command hint, and an accessible install link in detail", async () => {
    const t = await loaded();
    await click(rosterButton("Copilot CLI"));
    const copilotCard = document.querySelector("article.agent-card")!;
    expect(copilotCard.textContent).toMatch(/No sign-in confirmation for Copilot CLI yet\./);
    expect(copilotCard.querySelector("a.install-url")).toBeNull();
    await click(button("← All agents"));
    const cursor = Array.from(document.querySelectorAll("article.agent-card")).find((card) =>
      /Cursor/.test(card.querySelector("h2")?.textContent ?? ""),
    )!;
    expect(cursor.textContent).toMatch(/Cursor Settings → Sign In/);
    expect(cursor.querySelector("code")).toBeNull();
    expect(cursor.textContent).toMatch(/Not checked: the agent is not installed\./);
    const link = cursor.querySelector<HTMLAnchorElement>("a.install-url");
    expect(link).not.toBeNull();
    // A short, readable label for the site; the full address stays in the accessible name and the link itself.
    expect(link?.textContent).toBe("Official download page (cursor.com)");
    expect(link?.getAttribute("href")).toBe("https://cursor.com/download");
    expect(link?.getAttribute("target")).toBeNull();
    expect(link?.getAttribute("rel")).toBe("noopener noreferrer");
    expect(link?.getAttribute("aria-label")).toBe("Official download page for Cursor (https://cursor.com/download) — opens in your browser");
    expect(link?.tabIndex).toBe(0);
    link!.focus();
    expect(document.activeElement).toBe(link);
    const callsBefore = t.calls.length;
    let reachedNavigationBoundary = false;
    const onDocumentClick = (event: MouseEvent) => {
      reachedNavigationBoundary = !event.defaultPrevented;
      event.preventDefault();
    };
    document.addEventListener("click", onDocumentClick);
    try {
      await click(link!);
    } finally {
      document.removeEventListener("click", onDocumentClick);
    }
    expect(reachedNavigationBoundary).toBe(true);
    expect(t.calls.length).toBe(callsBefore);
    expect(document.querySelector("h1")?.textContent).toBe("Agents");
    expect(document.querySelectorAll("article.agent-card")).toHaveLength(4);
    expect(cursor.textContent).toMatch(/No \(skills and rules only\)/);
  });

  it("keeps ordinary Enter native and routes modified clicks, middle-click, and modified Enter onto single-window navigation", async () => {
    const t = await loaded();
    const group = document.querySelector<HTMLDetailsElement>("details.not-installed")!;
    group.open = true;
    const link = group.querySelector<HTMLAnchorElement>("a.install-url")!;
    link.focus();
    const callsBefore = t.calls.length;

    const unmodifiedNavigations: HTMLAnchorElement[] = [];
    const onDocumentClick = (event: MouseEvent) => {
      if (!event.defaultPrevented && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) {
        unmodifiedNavigations.push(event.target as HTMLAnchorElement);
        event.preventDefault();
      }
    };
    document.addEventListener("click", onDocumentClick);
    try {
      // Ordinary Enter stays untouched so native keyboard activation runs once without double-firing.
      let ordinaryEnterCancelled = false;
      await emit(() => {
        ordinaryEnterCancelled = !link.dispatchEvent(
          new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }),
        );
      });
      expect(ordinaryEnterCancelled).toBe(false);
      expect(unmodifiedNavigations).toHaveLength(0);

      // Cmd/Ctrl/Shift/Alt+Click are cancelled as popup/download gestures and re-dispatched as single-window clicks.
      for (const modifier of [
        { metaKey: true },
        { ctrlKey: true },
        { shiftKey: true },
        { altKey: true },
      ] as const) {
        const before = unmodifiedNavigations.length;
        let modifiedCancelled = false;
        await emit(() => {
          modifiedCancelled = !link.dispatchEvent(
            new MouseEvent("click", { bubbles: true, cancelable: true, ...modifier }),
          );
        });
        expect(modifiedCancelled).toBe(true);
        expect(unmodifiedNavigations).toHaveLength(before + 1);
        expect(unmodifiedNavigations.at(-1)).toBe(link);
      }

      // Middle-click routes onto the same single-window navigation path; right-click stays untouched.
      const beforeAux = unmodifiedNavigations.length;
      let middleCancelled = false;
      let rightCancelled = false;
      await emit(() => {
        middleCancelled = !link.dispatchEvent(
          new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 }),
        );
        rightCancelled = !link.dispatchEvent(
          new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 2 }),
        );
      });
      expect(middleCancelled).toBe(true);
      expect(rightCancelled).toBe(false);
      expect(unmodifiedNavigations).toHaveLength(beforeAux + 1);

      // Modified Enter also routes onto the same single-window navigation path.
      const beforeModEnter = unmodifiedNavigations.length;
      let modEnterCancelled = false;
      await emit(() => {
        modEnterCancelled = !link.dispatchEvent(
          new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, metaKey: true }),
        );
      });
      expect(modEnterCancelled).toBe(true);
      expect(unmodifiedNavigations).toHaveLength(beforeModEnter + 1);
    } finally {
      document.removeEventListener("click", onDocumentClick);
    }
    expect(t.calls.length).toBe(callsBefore);
    expect(document.querySelector("h1")?.textContent).toBe("Home");
  });

  it("refuses to render an interactive link when a synthetic missing agent has a non-HTTPS install URL", async () => {
    const badMissing: AgentStatusDto = { ...cursorMissing, install_url: "javascript:alert(1)" };
    await loaded([codexSignedOut, badMissing]);
    const group = document.querySelector<HTMLDetailsElement>("details.not-installed");
    expect(group?.querySelector("a.install-url")).toBeNull();
    expect(group?.querySelector("span.install-url")?.textContent).toBe("javascript:alert(1)");

    await click(rosterButton("Agents"));
    const cursor = Array.from(document.querySelectorAll("article.agent-card")).find((card) =>
      /Cursor/.test(card.querySelector("h2")?.textContent ?? ""),
    )!;
    expect(cursor.querySelector("a.install-url")).toBeNull();
    expect(cursor.querySelector("span.install-url")?.textContent).toBe("javascript:alert(1)");
  });
});

describe("manual rescan", () => {
  async function onAgentsPage() {
    const t = await loaded();
    await click(rosterButton("Agents"));
    return t;
  }

  it("rescans every agent with sign-in, shows progress, blocks a second start and re-reads the cache on done", async () => {
    const t = await onAgentsPage();
    await click(button("↻ Rescan agents"));
    expect(t.probeRequests.at(-1)).toEqual({ sign_in: true, focus: false });
    expect(button("↻ Rescan agents").disabled).toBe(true);
    await click(button("↻ Rescan agents"));
    // The second click starts nothing; the other requests are the automatic checks of the agents on the page.
    expect(t.probeRequests.filter((req) => !req.capability_checks)).toHaveLength(2);
    await emit(() => t.emitProbe({ event: "progress", data: { phase: "probe-agents", done: 3, total: 7 } }));
    expect(document.querySelector('[aria-label="Agent check"]')?.textContent).toMatch(/probe-agents\) 3 \/ 7/);
    const before = reads(t);
    t.agents = [{ ...codexSignedOut, status: "ok", sign_in: "signed-in" }];
    await emit(() => t.emitProbe({ event: "done", data: t.agents }));
    expect(reads(t)).toBe(before + 1);
    expect(document.querySelector('[aria-label="Agent check"]')).toBeNull();
    expect(button("↻ Rescan agents").disabled).toBe(false);
    expect(toastText()).toMatch(/Agents checked: 1 agent\(s\)\./);
    expect(statusWords(roster())).toBe("Signed in");
  });

  it("cancels its own check by task id and keeps the cached list", async () => {
    const t = await onAgentsPage();
    await click(button("↻ Rescan agents"));
    await click(button("Cancel check"));
    // The rescan is the newest probe; the automatic checks of the agents on the page started before it.
    expect(t.calls).toContain(`task_cancel:probe-${t.probeRequests.length}`);
    await emit(() => t.emitProbe({ event: "cancelled" }));
    expect(toastText()).toMatch(/Agent check cancelled\. Nothing changed\./);
    expect(document.querySelectorAll("article.agent-card")).toHaveLength(4);
    expect(button("↻ Rescan agents").disabled).toBe(false);
  });

  it("shows a failed check and a refused start as messages", async () => {
    const t = await onAgentsPage();
    await click(button("↻ Rescan agents"));
    await emit(() => t.emitProbe({ event: "failed", data: { code: "OAH_FILE_IO", message: "Read failed.", hint: null } }));
    expect(toastText()).toMatch(/OAH_FILE_IO: Read failed\./);
    t.override.startAgentsProbe = async () => {
      throw { code: "OAH_TASK_BUSY", message: "busy", hint: null };
    };
    await click(button("↻ Rescan agents"));
    expect(toastText()).toMatch(/already running; the list updates when it ends/);
    expect(button("↻ Rescan agents").disabled).toBe(false);
  });
});

describe("focus probe and rescan overlap", () => {
  it("follows agents-changed from the focus probe during a rescan, and an older read never replaces a newer one", async () => {
    const t = await loaded();
    await click(rosterButton("Agents"));
    await click(button("↻ Rescan agents"));

    // The native focus probe ends first: agents-changed invalidates, and the UI reads the cache.
    const focusRead = deferred<AgentStatusDto[]>();
    const rescanRead = deferred<AgentStatusDto[]>();
    const pending = [focusRead, rescanRead];
    t.override.agentsList = () => pending.shift()!.promise;
    await emit(() => t.emitAgentsChanged(sampleAgents.changed));
    expect(document.querySelector('[aria-label="Agent check"]')).not.toBeNull(); // the rescan still runs

    // The rescan ends next and its read answers first; the focus read answers last with older data.
    const newer: AgentStatusDto[] = [{ ...codexSignedOut, status: "ok", sign_in: "signed-in" }];
    await emit(() => t.emitProbe({ event: "done", data: newer }));
    await emit(() => rescanRead.resolve(newer));
    await emit(() => focusRead.resolve(SAMPLES));
    const words = Array.from(document.querySelectorAll("section.roster .roster-list .status-words")).map((m) => m.textContent);
    expect(words).toEqual(["Signed in"]);
    expect(document.querySelectorAll("article.agent-card")).toHaveLength(1);
    expect(document.querySelector('[aria-label="Agent check"]')).toBeNull();
  });

  it("re-reads the cache for every agents-changed, also after a project refresh", async () => {
    const t = await loaded();
    const before = reads(t);
    await emit(() => t.emitAgentsChanged({ agents: ["claude"] }));
    await emit(() => t.emitAgentsChanged({ agents: ["codex"] }));
    expect(reads(t)).toBe(before + 2);
  });
});

describe("agents-changed subscription lifetime", () => {
  it("waits for native completion subscription before starting the initial probe", async () => {
    const t = createFakeTransport();
    const subscribed = deferred<() => void>();
    t.override.onAgentsChanged = () => subscribed.promise;
    await mount(<App transport={t} />);
    expect(t.probeRequests).toEqual([]);

    await emit(() => subscribed.resolve(() => undefined));
    expect(t.probeRequests).toEqual([{ sign_in: true, focus: true }]);
  });

  it("shows the subscription failure without waiting for an event it cannot receive", async () => {
    const t = createFakeTransport();
    t.override.onAgentsChanged = async () => {
      throw { code: "OAH_FILE_IO", message: "Subscription unavailable.", hint: null };
    };
    t.override.startAgentsProbe = async () => {
      throw { code: "OAH_TASK_BUSY", message: "busy", hint: null };
    };
    await mount(<App transport={t} />);
    expect(t.probeRequests).toEqual([{ sign_in: true, focus: true }]);
    expect(rosterText()).not.toMatch(/checking/i);
    expect(toastText()).toMatch(/Subscription unavailable/);
  });

  it("unsubscribes on unmount, so a later event reads nothing", async () => {
    const t = await loaded();
    expect(t.agentsSubscribed()).toBe(true);
    await unmount();
    expect(t.calls).toContain("unlisten:agents-changed");
    expect(t.agentsSubscribed()).toBe(false);
    const before = reads(t);
    t.emitAgentsChanged(sampleAgents.changed);
    expect(reads(t)).toBe(before);
  });

  it("stops a subscription that answers only after the view is gone", async () => {
    const t = createFakeTransport();
    const subscribed = deferred<() => void>();
    let stopped = 0;
    t.override.onAgentsChanged = () => subscribed.promise;
    await mount(<App transport={t} />);
    await unmount();
    subscribed.resolve(() => {
      stopped += 1;
    });
    await subscribed.promise;
    await Promise.resolve();
    expect(stopped).toBe(1);
    expect(t.probeRequests).toEqual([]);
  });
});

describe("installation, sign-in and what OAH can do are told apart", () => {
  const KEYS: Array<keyof Capabilities> = [
    "detect", "sign_in", "skills_link", "native_switch", "model_read", "model_write", "hook_prompt", "pack_update",
  ];

  /** Loads the list and opens the Agents page with every card on it. */
  async function allAgents(list: AgentStatusDto[]) {
    const t = await loaded(list);
    await click(rosterButton("Agents"));
    return t;
  }

  it("counts finding an agent as proof of its install row only, and upgrades nothing else", async () => {
    await allAgents(syntheticAgentList);
    // Gemini CLI: found on this computer, while OAH's registry certifies none of the eight. Finding it is the
    // evidence for Detect install here, so that row and the count agree with "Found"; nothing else is upgraded.
    expect(KEYS.map((key) => syntheticAgents.gemini.capabilities[key])).toEqual(KEYS.map(() => "unknown"));
    const gemini = cardOf("gemini");
    expect(gemini?.querySelector(".agent-install")?.textContent).toBe("Installed");
    expect(statusWords(gemini)).toBe("Unverifiable");
    expect(statusWords(rosterButton("Gemini CLI"))).toBe("Unverifiable");
    expect(gemini?.textContent).toContain("Found on this computer.");
    expect(capability(gemini, "detect")).toEqual({ state: "verified", support: "Verified", found: "Found: 0.71.1" });
    expect(gemini?.querySelector('[data-capability="detect"]')?.getAttribute("data-recorded")).toBe("unknown");
    expect(capability(gemini, "sign_in")).toEqual({ state: "unknown", support: "Not verified", found: "Unverifiable" });
    expect(gemini?.querySelector('[data-fact="sign-in"]')?.textContent)
      .toBe("Unverifiable. Personal consumer accounts or API keys cannot be confirmed as a Google Workspace / Business session.");
    expect(gemini?.querySelector(".capability-details summary")?.textContent).toBe("What OAH can do with Gemini CLI: 1 of 8 verified");
    expect(KEYS.map((key) => capability(gemini, key).support)).toEqual([
      "Verified", "Not verified", "Not verified", "Not verified", "Not verified", "Not verified", "Not verified", "Not verified",
    ]);
    // Copilot CLI: not on this computer, though OAH has a verified way to look for it.
    const copilot = cardOf("copilot");
    expect(copilot?.querySelector(".agent-install")?.textContent).toBe("Not installed");
    expect(copilot?.querySelector(".agent-status")).toBeNull();
    expect(capability(copilot, "detect")).toEqual({ state: "verified", support: "Verified", found: "Not found" });
    expect(capability(copilot, "sign_in").found).toBe(NOT_LOOKED_AT);
    expect(copilot?.querySelector('[data-fact="sign-in"]')?.textContent).toBe("Not checked: the agent is not installed.");
    // Claude Code: only a live result reads as signed in.
    const claude = cardOf("claude");
    expect(statusWords(claude)).toBe("Signed in");
    expect(capability(claude, "sign_in")).toEqual({ state: "verified", support: "Verified", found: "Signed in" });
    expect(claude?.querySelector('[data-fact="sign-in"]')?.textContent).toBe("Signed in. A live check on this computer confirmed it.");
  });

  it("distinguishes Gemini CLI signed-out, unverifiable, and Business / Workspace signed-in states", async () => {
    const t = await allAgents([
      { ...syntheticAgents.gemini, status: "ok", sign_in: "signed-in" },
    ]);
    let gemini = cardOf("gemini");
    expect(statusWords(gemini)).toBe("Business / Workspace signed in");
    expect(statusWords(rosterButton("Gemini CLI"))).toBe("Business / Workspace signed in");
    expect(capability(gemini, "sign_in").found).toBe("Business / Workspace signed in");

    t.agents = [{ ...syntheticAgents.gemini, status: "not-signed-in", sign_in: "signed-out" }];
    await emit(() => t.emitAgentsChanged({ agents: ["gemini"] }));
    gemini = cardOf("gemini");
    expect(statusWords(gemini)).toBe("Signed out");
    expect(statusWords(rosterButton("Gemini CLI"))).toBe("Signed out");
    expect(capability(gemini, "sign_in").found).toBe("Signed out");

    t.agents = [{ ...syntheticAgents.gemini, status: "sign-in-unknown", sign_in: "unknown" }];
    await emit(() => t.emitAgentsChanged({ agents: ["gemini"] }));
    gemini = cardOf("gemini");
    expect(statusWords(gemini)).toBe("Unverifiable");
    expect(statusWords(rosterButton("Gemini CLI"))).toBe("Unverifiable");
    expect(capability(gemini, "sign_in").found).toBe("Unverifiable");
  });

  it("renders Grok as a first-class agent with mark, version, and grok login hint", async () => {
    await allAgents([syntheticAgents.grok]);
    const grok = cardOf("grok");
    expect(grok?.querySelector("h2")?.textContent).toBe("Grok");
    expect(grok?.querySelector('.agent-mark[data-agent="grok"] img')).not.toBeNull();
    expect(statusWords(grok)).toBe("Not signed in");
    expect(grok?.textContent).toContain("grok login");
  });

  it("never shows diagnostic or secret text in the version field when a probe fails", async () => {
    const failedGrok: AgentStatusDto = {
      ...syntheticAgents.grok,
      installed: false,
      status: "error",
      version: null,
      sign_in: "unknown",
      problem: {
        code: "OAH_AGENT_PROBE_FAILED",
        message: "'grok --version' exited with code 1",
        hint: "Run the agent's command in a terminal to see what is wrong, then refresh.",
      },
    };
    await allAgents([failedGrok]);
    const grok = cardOf("grok")!;
    expect(grok.querySelector("dl.agent-facts dd:nth-of-type(2)")?.textContent).toBe("—");
    expect(grok.textContent).not.toContain("XAI_API_KEY");
    expect(grok.textContent).not.toContain("SYNTHETIC_SENTINEL");
  });

  it("gives all eight capabilities for every agent and words only a found agent's install row above the registry", async () => {
    const list = syntheticAgentList.map((agent): AgentStatusDto =>
      agent.id === "antigravity"
        ? { ...agent, capabilities: { ...agent.capabilities, hook_prompt: "none", pack_update: "none" } }
        : agent,
    );
    await allAgents(list);
    const words = { verified: "Verified", unknown: "Not verified", none: "Not supported" } as const;
    for (const agent of list) {
      const card = cardOf(agent.id)!;
      const rows = Array.from(card.querySelectorAll("[data-capability]"));
      expect(rows.map((row) => row.getAttribute("data-capability")), agent.id).toEqual(KEYS);
      // The one row a check on this computer can prove is Detect install, and only by finding the agent.
      const expected = (key: keyof Capabilities) => (key === "detect" && agent.installed ? "verified" : agent.capabilities[key]);
      for (const key of KEYS) {
        const shown = capability(card, key);
        expect(shown.state, `${agent.id}.${key}`).toBe(expected(key));
        expect(shown.support, `${agent.id}.${key}`).toBe(words[expected(key)]);
        expect(card.querySelector(`[data-capability="${key}"]`)?.getAttribute("data-recorded"), `${agent.id}.${key}`)
          .toBe(agent.capabilities[key]);
      }
      // Every row says what the capability is, in a sentence.
      expect(rows.every((row) => (row.querySelector(".capability-meaning")?.textContent ?? "").endsWith("."))).toBe(true);
      const verified = KEYS.filter((key) => expected(key) === "verified").length;
      expect(card.querySelector(".capability-details summary")?.textContent).toContain(`${verified} of 8 verified`);
    }
    const legend = Array.from(cardOf("antigravity")!.querySelectorAll(".capability-legend dt")).map((term) => term.textContent);
    expect(legend).toEqual(["Verified", "Confirmed on this computer", "Not verified", "Not supported", "—"]);
    expect(cardOf("antigravity")?.querySelector(".capability-legend")?.textContent)
      .toContain("It does not act on it and does not claim that it works.");
  });

  it("keeps OpenCode's provider connections apart from a sign-in across unchecked, counted, zero, failed and unsupported states", async () => {
    const t = await allAgents(syntheticAgentList);
    expect(statusWords(cardOf("opencode"))).toBe("Provider connections: check needed");
    expect(statusWords(rosterButton("OpenCode"))).toBe("Provider connections: check needed");
    expect(cardOf("opencode")?.querySelector('[data-fact="saved-connections"]')?.textContent)
      .toBe("Not checked yet. Choose Check provider connections to read them.");
    await click(button("Check provider connections"));
    t.agents = syntheticAgentList.map((agent) => (agent.id === "opencode" ? syntheticOpenCodeChecked : agent));
    await emit(() => t.emitProbe({ event: "done", data: t.agents }));
    const card = cardOf("opencode");
    expect(statusWords(card)).toBe("4 provider connections");
    expect(statusWords(rosterButton("OpenCode"))).toBe("4 provider connections");
    expect(capability(card, "sign_in")).toEqual({
      state: "unknown",
      support: "Not verified",
      found: "4 provider connections, not a live sign-in",
    });
    expect(capability(card, "model_read").found).toBe("No default model reported");
    expect(card?.textContent).not.toMatch(/Connections found|Signed in/);
    expect(syntheticAgents.opencode.sign_in).toBe("unknown");

    // Zero connections and a failed/malformed read each stay distinct even when a default model is reported.
    await click(button("Check provider connections again"));
    t.agents = syntheticAgentList.map((agent) => (agent.id === "opencode"
      ? { ...agent, opencode: { checked: true, saved_connections: 0, default_model: "local/model" } }
      : agent));
    await emit(() => t.emitProbe({ event: "done", data: t.agents }));
    expect(statusWords(cardOf("opencode"))).toBe("No provider connections");
    expect(statusWords(rosterButton("OpenCode"))).toBe("No provider connections");
    expect(cardOf("opencode")?.querySelector('[data-fact="sign-in"]')?.textContent)
      .toBe("No provider connections found. OpenCode has no live sign-in check, and can also use local models.");
    expect(capability(cardOf("opencode"), "sign_in").found).toBe("No provider connections");

    await click(button("Check provider connections again"));
    t.agents = syntheticAgentList.map((agent) => (agent.id === "opencode"
      ? {
        ...agent,
        opencode: { checked: true, saved_connections: null, default_model: "local/model" },
        capability_results: { sign_in: { state: "failed", reason: "sign-in-failed", revision: 4 } },
      }
      : agent));
    await emit(() => t.emitProbe({ event: "done", data: t.agents }));
    expect(statusWords(cardOf("opencode"))).toBe("Provider connection check failed");
    expect(statusWords(rosterButton("OpenCode"))).toBe("Provider connection check failed");
    expect(cardOf("opencode")?.querySelector('[data-fact="sign-in"]')?.textContent)
      .toBe("Provider connections could not be read. Check OpenCode or run /connect in OpenCode.");
    expect(cardOf("opencode")?.querySelector('[data-capability="sign_in"] .capability-result')?.textContent)
      .toBe("Check did not pass. Provider connections could not be read.");

    // A failed sign-in check with another reason code still reads as a failed provider-connection read, badge and evidence alike.
    await click(button("Check provider connections again"));
    t.agents = syntheticAgentList.map((agent) => (agent.id === "opencode"
      ? {
        ...agent,
        opencode: { checked: true, saved_connections: 2, default_model: "local/model" },
        capability_results: { sign_in: { state: "failed", reason: "read-failed", revision: 5 } },
      }
      : agent));
    await emit(() => t.emitProbe({ event: "done", data: t.agents }));
    expect(statusWords(cardOf("opencode"))).toBe("Provider connection check failed");
    expect(cardOf("opencode")?.querySelector('[data-capability="sign_in"] .capability-result')?.textContent)
      .toBe("Check did not pass. Provider connections could not be read.");

    // Older/unsupported OpenCode without `opencode` details keeps honest Sign-in unknown wording.
    t.agents = syntheticAgentList.map((agent) => (agent.id === "opencode"
      ? { ...agent, opencode: undefined }
      : agent));
    await emit(() => t.emitAgentsChanged({ agents: ["opencode"] }));
    expect(statusWords(cardOf("opencode"))).toBe("Sign-in unknown");
    expect(statusWords(rosterButton("OpenCode"))).toBe("Sign-in unknown");
  });

  it("keeps OpenCode roster, header, summary and detail in sync when scoped sign-in updates prior full details", async () => {
    const base: AgentStatusDto = {
      ...syntheticAgents.opencode,
      opencode: { checked: true, saved_connections: 1, default_model: "synthetic/combined" },
      capability_results: { sign_in: { state: "unavailable", reason: "saved-connections", revision: 1 } },
    };
    const t = await loaded([base]);
    await click(rosterButton("OpenCode"));
    const card = () => cardOf("opencode");
    expect(statusWords(rosterButton("OpenCode"))).toBe("1 provider connection");
    expect(statusWords(card())).toBe("1 provider connection");
    expect(card()?.querySelector('[data-fact="sign-in"]')?.textContent)
      .toBe("1 provider connection reported. Provider credentials, environment connections, or a default model are not a live sign-in.");
    expect(card()?.textContent).toMatch(/Default model\s*synthetic\/combined/);

    // Scoped sign_in check updates 1 -> 4, 4 -> 0, and 0 -> failed while preserving default_model.
    const steps: Array<{
      saved_connections: number | null;
      result: { state: "unavailable" | "failed"; reason: "saved-connections" | "no-saved-connections" | "sign-in-failed"; revision: number };
      badge: string;
      fact: string;
    }> = [
      {
        saved_connections: 4,
        result: { state: "unavailable", reason: "saved-connections", revision: 2 },
        badge: "4 provider connections",
        fact: "4 provider connections reported. Provider credentials, environment connections, or a default model are not a live sign-in.",
      },
      {
        saved_connections: 0,
        result: { state: "unavailable", reason: "no-saved-connections", revision: 3 },
        badge: "No provider connections",
        fact: "No provider connections found. OpenCode has no live sign-in check, and can also use local models.",
      },
      {
        saved_connections: null,
        result: { state: "failed", reason: "sign-in-failed", revision: 4 },
        badge: "Provider connection check failed",
        fact: "Provider connections could not be read. Check OpenCode or run /connect in OpenCode.",
      },
    ];
    for (const step of steps) {
      const next: AgentStatusDto = {
        ...base,
        opencode: { checked: true, saved_connections: step.saved_connections, default_model: "synthetic/combined" },
        capability_results: { sign_in: step.result },
      };
      t.agents = [next];
      await click(card()!.querySelector<HTMLButtonElement>('[data-capability="sign_in"] .capability-check-button')!);
      await emit(() => t.emitProbe({ event: "done", data: [next] }));
      expect(statusWords(rosterButton("OpenCode"))).toBe(step.badge);
      expect(statusWords(card())).toBe(step.badge);
      expect(card()?.querySelector('[data-fact="sign-in"]')?.textContent).toBe(step.fact);
      expect(card()?.textContent).toMatch(/Default model\s*synthetic\/combined/);
    }

    // A scoped sign_in check before full details shows the count without claiming default_model was checked.
    const scopedOnly: AgentStatusDto = {
      ...syntheticAgents.opencode,
      opencode: { checked: false, saved_connections: 4, default_model: null },
      capability_results: { sign_in: { state: "unavailable", reason: "saved-connections", revision: 5 } },
    };
    t.agents = [scopedOnly];
    await emit(() => t.emitAgentsChanged({ agents: ["opencode"] }));
    expect(statusWords(rosterButton("OpenCode"))).toBe("4 provider connections");
    expect(statusWords(card())).toBe("4 provider connections");
    expect(card()?.textContent).not.toContain("Default model");
    expect(capability(card(), "model_read").found).toBe("On request");
  });

  it("shows Antigravity signed-in, signed-out, unknown and failed statuses truthfully", async () => {
    const signedIn: AgentStatusDto = {
      ...syntheticAgents.antigravity,
      status: "ok",
      sign_in: "signed-in",
      capabilities: { ...syntheticAgents.antigravity.capabilities, sign_in: "verified" },
    };
    const t = await loaded([signedIn]);
    expect(statusWords(rosterButton("Antigravity"))).toBe("Signed in");
    await click(rosterButton("Antigravity"));
    expect(statusWords(cardOf("antigravity"))).toBe("Signed in");
    expect(cardOf("antigravity")?.querySelector('[data-fact="sign-in"]')?.textContent)
      .toBe("Signed in. A live check on this computer confirmed it.");

    t.agents = [{ ...signedIn, status: "not-signed-in", sign_in: "signed-out" }];
    await emit(() => t.emitAgentsChanged({ agents: ["antigravity"] }));
    expect(statusWords(rosterButton("Antigravity"))).toBe("Not signed in");
    expect(statusWords(cardOf("antigravity"))).toBe("Not signed in");

    t.agents = [{ ...signedIn, status: "sign-in-unknown", sign_in: "unknown" }];
    await emit(() => t.emitAgentsChanged({ agents: ["antigravity"] }));
    expect(statusWords(rosterButton("Antigravity"))).toBe("Sign-in unknown");
    expect(cardOf("antigravity")?.querySelector('[data-fact="sign-in"]')?.textContent)
      .toBe("Not confirmed. The live check gave no result this time.");

    t.agents = [{
      ...signedIn,
      status: "error",
      sign_in: "unknown",
      problem: { code: "OAH_AGENT_PROBE_FAILED", message: "'agy login --status' exited with code 2", hint: null },
    }];
    await emit(() => t.emitAgentsChanged({ agents: ["antigravity"] }));
    expect(statusWords(rosterButton("Antigravity"))).toBe("Check failed");
    expect(cardOf("antigravity")?.querySelector(".agent-problem")?.textContent).toContain("OAH_AGENT_PROBE_FAILED");
  });
});

describe("existing pages keep working beside the roster", () => {
  it("keeps the section buttons and their pages", async () => {
    await loaded();
    const rail = Array.from(document.querySelectorAll("nav.rail button")).map((n) => n.textContent);
    expect(rail).toEqual(["Home", "Next Step", "Auto Progress", "Wiki", "Impact Map", "Working", "Verification", "Supervisor", "Team Workflow", "Project Settings", "Find Skills & Plugins", "Skill Management", "Plugin Management", "Settings"]);
    await click(button("Skill Management"));
    expect(document.querySelector("h1")?.textContent).toBe("Skill Management");
    expect(byText("p", /No skills installed in your user folders/)).not.toBeNull();
  });
});
