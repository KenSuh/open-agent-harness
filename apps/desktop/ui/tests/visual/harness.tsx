// 한국어: 시각 기준선 하니스 — 합성 응답만 쓰는 가짜 전송 계층으로 앱을 띄우고 URL 의 사례 이름대로 화면 상태를 만든다 (운영 번들에 포함되지 않음).
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "../../src/App";
import "../../src/styles.css";
import type { Theme } from "../../src/contract";
import type { LanguageChoice } from "../../src/i18n";
import { createSyntheticTransport, type SyntheticMap } from "../support/syntheticTransport";

const params = new URLSearchParams(window.location.search);
const scenarioName = params.get("case") ?? "unopened";
const theme = (params.get("theme") ?? "light") as Theme;
const requested = params.get("lang");
const language: LanguageChoice = requested === "en" || requested === "ko" ? requested : "auto";

type MapCard = SyntheticMap;

const sleep = (ms: number) => new Promise<void>((resolve) => window.setTimeout(resolve, ms));

async function until<T>(read: () => T | null | undefined, what: string): Promise<T> {
  for (let attempt = 0; attempt < 120; attempt += 1) {
    const value = read();
    if (value) return value;
    await sleep(25);
  }
  throw new Error("not found: " + what);
}

const one = (selector: string) => document.querySelector<HTMLElement>(selector);
const byText = (selector: string, text: RegExp) =>
  Array.from(document.querySelectorAll<HTMLElement>(selector)).find((node) => text.test(node.textContent ?? "")) ?? null;

type Step = () => Promise<void>;

/** Presses the first element that matches a selector, or the first of `within` whose text matches. */
function press(target: string | RegExp, within = "button"): Step {
  return async () => {
    const element =
      typeof target === "string" ? await until(() => one(target), target) : await until(() => byText(within, target), String(target));
    element.click();
    await sleep(60);
  };
}

const shown = (selector: string): Step => async () => {
  await until(() => one(selector), selector);
};

const fill = (selector: string, value: string): Step => async () => {
  const input = (await until(() => one(selector), selector)) as HTMLInputElement;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await sleep(30);
  input.form?.requestSubmit();
  await sleep(60);
};

// Stable hooks, not visible words: the same steps drive the English and the Korean screen.
const rail = (page: string) => press(`.rail-item[data-page="${page}"]`);
const toTools: Step[] = [rail("project-tools"), shown(".project-tools .tool-card")];
// The wiki card, its panel and the document integration live on the Wiki page; the map card and the explorer on the Impact Map page.
const toWiki: Step[] = [rail("wiki"), shown('.project-tools [data-tool="wiki"]')];
const toImpact: Step[] = [rail("impact"), shown('.project-tools [data-tool="impact-map"]')];
const toExplore: Step = rail("explore");
const agent = (id: string): Step[] => [press(`.roster-item[data-agent="${id}"]`), shown(".agent-card")];
const mapAction = press(".impact-map-actions .tool-save");

interface Scenario {
  opened: boolean;
  map?: MapCard;
  /** Keeps an Impact Map run going instead of answering it. */
  holdMap?: boolean;
  steps: Step[];
  /** What the capture should start at. */
  focus?: string;
  ranking?: "live" | "stale" | "unavailable" | "loading";
  pluginChecks?: "answer" | "hold" | "fail";
  wiki?: "ready" | "choose";
  wikiImport?: "finish" | "hold";
  impactQuery?: "fresh" | "tool-changed";
  activity?: "busy" | "empty" | "unavailable";
  /** How the graph window launch answers: it opens, or native refuses it. */
  graphOpen?: "open" | "fail";
  update?: "available";
  cliPath?: "needs-shell-setup";
  jev?: "approved";
  bridge?: "connected";
}

const importOpen: Step[] = [...toWiki, press("[data-wiki-import-toggle]"), shown(".wiki-import-list")];
const importChoice: Step[] = [...importOpen, press("[data-import-integrate]"), press('.wiki-import-agents input[value="claude"]')];

const pasteRepository = fill('.explore input[type="text"]', "https://github.com/example-org/agent-kit");

const SCENARIOS: Record<string, Scenario> = {
  unopened: { opened: false, steps: [] },
  "unopened-workflow": { opened: false, steps: [rail("team-workflow")] },
  "unopened-tools": { opened: false, steps: [rail("project-tools"), shown(".empty-state")] },
  workflow: { opened: true, steps: [rail("team-workflow"), shown(".section-cards")] },
  tools: { opened: true, steps: toTools, focus: ".project-tools" },
  "wiki-search": {
    opened: true,
    steps: [...toWiki, press("#project-wiki-open"), fill("#project-wiki-query", "출시"), shown(".wiki-search-status")],
    focus: ".wiki-panel",
  },
  "wiki-note": {
    opened: true,
    steps: [
      ...toWiki, press("#project-wiki-open"), press(".wiki-search .tool-settings-actions button"), shown(".wiki-explorer .explorer-focal"),
      press(/2026-출시-계획\.md/, ".wiki-explorer .explorer-item"), press(".wiki-explorer .explorer-card .tool-save"),
      shown('.wiki-explorer .explorer-focal[data-note="결정/2026-출시-계획.md"]'), press(/회의록/, ".wiki-explorer .explorer-item"),
    ],
    focus: ".wiki-explorer",
  },
  "wiki-note-hub": {
    opened: true,
    steps: [
      ...toWiki, press("#project-wiki-open"), press(".wiki-search .tool-settings-actions button"), shown(".wiki-explorer .explorer-focal"),
      press(/허브\.md/, ".wiki-explorer .explorer-item"), press(".wiki-explorer .explorer-card .tool-save"),
      shown('.wiki-explorer .explorer-focal[data-note="허브.md"]'),
    ],
    focus: ".wiki-explorer",
  },
  "impact-file": {
    opened: true,
    steps: [
      ...toImpact, fill('.impact-explorer input[type="text"]', "src/checkout/payment.ts"), shown(".impact-explorer .explorer-focal"),
      press('.impact-explorer .explorer-group[data-tone="linked"] .explorer-item'),
    ],
    focus: ".impact-explorer",
  },
  "impact-table": {
    opened: true,
    steps: [
      ...toImpact, fill('.impact-explorer input[type="text"]', "db_table:orders"), shown(".impact-explorer .explorer-focal"),
      press('.impact-explorer .explorer-group[data-tone="uncertain"] .explorer-item'),
    ],
    focus: ".impact-explorer",
  },
  "impact-stale": {
    opened: true,
    impactQuery: "tool-changed",
    steps: [...toImpact, fill('.impact-explorer input[type="text"]', "src/checkout/payment.ts"), shown(".impact-explorer [data-reason]")],
    focus: ".impact-explorer",
  },
  "wiki-index": {
    opened: true,
    steps: [...toWiki, press(".wiki-index-toggle"), shown(".wiki-index-state")],
    focus: ".wiki-index",
  },
  "wiki-import-select": { opened: true, steps: importOpen, focus: ".wiki-import" },
  "wiki-import-choice": { opened: true, steps: importChoice, focus: ".wiki-import" },
  "wiki-import-progress": {
    opened: true,
    wikiImport: "hold",
    steps: [...importChoice, press("[data-import-start]"), shown('.wiki-import-progress[data-phase="wiki-agent"]')],
    focus: ".wiki-import",
  },
  "wiki-import-done": { opened: true, steps: [...importChoice, press("[data-import-start]"), shown(".wiki-import-result")], focus: ".wiki-import" },
  "map-build": { opened: true, map: "noMap", steps: [...toImpact, mapAction], focus: ".project-tools" },
  "map-refreshed": {
    opened: true,
    steps: [...toImpact, mapAction, shown(".tool-status[data-checked]")],
    focus: ".project-tools",
  },
  "map-graphify": {
    opened: true,
    steps: [...toImpact, press(".impact-map-actions .tool-optional button"), shown(".tool-optional-result")],
    focus: ".project-tools",
  },
  "tool-editor": {
    opened: true,
    steps: [...toImpact, press("#project-tool-edit-impact-map"), shown(".tool-settings .tool-fields")],
    focus: ".project-tools",
  },
  switched: { opened: true, steps: [...toTools, press("#project-open"), shown(".project-tools .tool-card")] },
  // The saved project is restored read-only: the fixture's wiki and map are read as on disk and need attention; nothing is written.
  "tools-unprepared": { opened: true, steps: [...toTools, shown('.project-prep[data-prep="attention"]')], focus: ".project-prep" },
  prepared: {
    opened: true,
    steps: [press("#project-open"), shown('.prep-status[data-prep="ready"]'), ...toTools, shown('.project-prep[data-prep="ready"]')],
    focus: ".project-prep",
  },
  "prep-attention": {
    opened: true,
    wiki: "choose",
    steps: [press("#project-open"), shown('.prep-status[data-prep="attention"]'), ...toTools, shown('.project-prep[data-prep="attention"]')],
    focus: ".project-prep",
  },
  "other-project-run": {
    opened: true,
    map: "noMap",
    holdMap: true,
    steps: [...toImpact, mapAction, press("#project-open"), shown("[data-other-project-tasks]")],
  },
  agents: { opened: true, steps: [...agent("claude"), press("[data-all-agents]")] },
  "agent-claude": { opened: true, steps: agent("claude") },
  "agent-gemini": { opened: true, steps: agent("gemini") },
  "agent-opencode": { opened: true, steps: agent("opencode") },
  "agent-opencode-checked": {
    opened: true,
    steps: [...agent("opencode"), press(".agent-check button"), shown('[data-capability="sign_in"] .capability-evidence')],
  },
  "agent-claude-checked": {
    opened: true,
    steps: [...agent("claude"), shown('[data-fact="update"] '), press('[data-action="check-all"]'), shown('[data-capability="pack_update"] .capability-result[data-result="unavailable"]')],
  },
  "agent-claude-updated": {
    opened: true,
    steps: [...agent("claude"), press('[data-action="update"]'), shown(".model-picker select")],
    focus: ".agent-maintenance",
  },
  "agent-cursor": { opened: true, steps: agent("cursor") },
  "agent-cursor-installed": {
    opened: true,
    steps: [...agent("cursor"), press('[data-action="install"]'), shown(".model-picker select")],
    focus: ".agent-maintenance",
  },
  settings: { opened: true, steps: [rail("settings")] },
  explore: { opened: true, steps: [toExplore, shown(".ranking-row")] },
  installed: { opened: true, steps: [rail("installed")] },
  "explore-unopened": { opened: false, steps: [toExplore, shown(".ranking-row")] },
  "ranking-stale": { opened: true, ranking: "stale", steps: [toExplore, shown("[data-stale]")], focus: ".discovery-ranking" },
  "ranking-error": { opened: true, ranking: "unavailable", steps: [toExplore, shown('.ranking [role="alert"]')], focus: ".discovery-ranking" },
  "ranking-loading": { opened: true, ranking: "loading", steps: [toExplore], focus: ".discovery-ranking" },
  "discover-plugins": { opened: true, steps: [toExplore, press('[data-kind="plugin"]'), shown(".plugin-discovery")] },
  "discover-results": {
    opened: true,
    steps: [toExplore, press('[data-kind="plugin"]'), press('.plugin-discovery [data-agent="codex"]'), fill('.plugin-discovery input[type="search"]', "doc"), shown(".plugin-discovery [data-plugin]")],
  },
  "discover-confirm": {
    opened: true,
    steps: [
      toExplore, press('[data-kind="plugin"]'), press('.plugin-discovery [data-agent="codex"]'), fill('.plugin-discovery input[type="search"]', "doc"),
      press('.plugin-discovery [data-action="install"]'), shown(".plugin-confirm"),
    ],
    focus: ".plugin-discovery",
  },
  "discover-unsupported": {
    opened: true,
    steps: [toExplore, press('[data-kind="plugin"]'), press('.plugin-discovery [data-agent="gemini"]'), fill('.plugin-discovery input[type="search"]', "doc"), shown('.plugin-discovery [data-list-state]')],
  },
  plugins: { opened: true, steps: [rail("plugins"), press('.plugins [data-agent="codex"]'), shown('[data-plugin="ponytail@ponytail"]')] },
  "plugins-confirm": {
    opened: true,
    steps: [rail("plugins"), press('.plugins [data-agent="codex"]'), press('[data-plugin="ponytail@ponytail"] [data-action="disable"]'), shown(".plugin-confirm")],
  },
  "plugins-applied": {
    opened: true,
    steps: [
      rail("plugins"), press('.plugins [data-agent="codex"]'), press('[data-plugin="ponytail@ponytail"] [data-action="disable"]'),
      press(".plugin-confirm .tool-save"), shown("[data-outcome]"),
    ],
  },
  "plugin-repository-checking": {
    opened: true,
    pluginChecks: "hold",
    steps: [toExplore, pasteRepository, shown("[data-plugin-checking]")],
    focus: ".explore",
  },
  "plugin-repository": { opened: true, steps: [toExplore, pasteRepository, shown('[data-plugin-agent="gemini"]')], focus: ".explore" },
  "plugin-repository-failed": { opened: true, pluginChecks: "fail", steps: [toExplore, pasteRepository, shown("[data-plugin-check-failed]")], focus: ".explore" },
  "plugin-repository-open": {
    opened: true,
    steps: [toExplore, pasteRepository, press('[data-plugin-agent="codex"]'), shown("[data-scope]")],
  },
  "plugins-unsupported": { opened: true, steps: [rail("plugins"), press('.plugins [data-agent="gemini"]'), shown('[data-list-state="unsupported"]')] },
  "plugins-empty": { opened: true, steps: [rail("plugins"), press('.plugins [data-agent="opencode"]'), shown('[data-list-state="empty"]')] },
  "plugins-error": { opened: true, steps: [rail("plugins"), press('.plugins [data-agent="antigravity"]'), shown('[data-list-state="error"]')] },
  home: { opened: true, steps: [shown(".hero")] },
  next: { opened: true, steps: [rail("next"), shown(".home-steps")] },
  "next-prepared": { opened: true, steps: [press("#project-open"), shown('.prep-status[data-prep="ready"]'), rail("next"), shown(".home-steps")] },
  "home-recent": { opened: false, steps: [shown("[data-recent]")] },
  setup: { opened: false, steps: [press("[data-home-open]"), shown('[data-setup-step="agents"] [data-setup-agent]')] },
  "setup-rules": { opened: false, steps: [press("[data-home-open]"), shown("[data-setup-next]"), press("[data-setup-next]"), shown("[data-setup-stage]")] },
  "setup-result": { opened: false, steps: [press("[data-home-open]"), shown("[data-setup-next]"), press("[data-setup-next]"), shown("[data-setup-later]"), press("[data-setup-later]"), shown('.prep-ledger [data-step="wiki"]')] },
  "setup-from-status": { opened: true, steps: [shown(".prep-status"), press(".prep-status"), shown('.prep-ledger [data-step="impact-map"]')] },
  "home-continued": { opened: false, steps: [press("[data-home-continue]"), shown("[data-home-next]")] },
  "unopened-wiki": { opened: false, steps: [rail("wiki"), shown(".empty-state")] },
  wiki: { opened: true, steps: toWiki, focus: ".project-tools" },
  impact: { opened: true, steps: toImpact, focus: ".project-tools" },
  working: { opened: true, steps: [rail("working"), shown('[role="tabpanel"] [data-impact-state]')], focus: ".working" },
  "working-second": {
    opened: true,
    steps: [
      rail("working"), shown('[data-lane="second"] .lm-node:not(.lm-empty)'),
      press("[data-relations-list]"), shown('section[data-edge-order="second"]'),
    ],
    focus: ".working",
  },
  "working-stale": {
    opened: true,
    steps: [rail("working"), press('[role="tab"][data-session="lease-2c91"]'), shown('[data-impact-state="stale"]')],
    focus: ".working",
  },
  "working-expired": {
    opened: true,
    steps: [rail("working"), press('[role="tab"][data-session="lease-0b44"]'), shown('[data-impact-state="unavailable"]')],
    focus: ".working",
  },
  "working-empty": { opened: true, activity: "empty", steps: [rail("working"), shown('[data-activity-state="empty"]')], focus: ".working" },
  "working-unavailable": { opened: true, activity: "unavailable", steps: [rail("working"), shown('[data-activity-state="unavailable"]')], focus: ".working" },
  verification: { opened: true, steps: [rail("verification"), shown("[data-gate]")], focus: ".verification" },
  "verification-session": { opened: true, steps: [rail("verification"), press('[data-group-by="session"]'), shown("[data-session-group]")], focus: ".verification" },
  supervisor: { opened: true, steps: [rail("supervisor"), shown(".sup-head")], focus: ".sup" },
  "wiki-help": { opened: true, steps: [...toWiki, press('[data-help="wiki-search"]'), shown("[data-help-dialog]")] },
  "impact-help": { opened: true, steps: [...toImpact, press('[data-help="impact-evidence"]'), shown("[data-help-dialog]")] },
  "settings-jev": { opened: true, steps: [rail("settings"), press('[data-settings-tab="jev"]'), shown(".jev-key-settings")] },
  "settings-gemini": { opened: true, steps: [rail("settings"), press('[data-settings-tab="gemini"]'), shown(".bridge-settings")] },
  "launcher-tip": { opened: true, steps: [rail("wiki"), shown(".project-tools"), async () => { one("#graph-launch-database")?.focus({ focusVisible: true } as FocusOptions); await sleep(80); }] },
  "launch-failed": { opened: true, graphOpen: "fail", steps: [rail("impact"), press("#graph-launch-wiki"), shown("[data-launch-failed]")] },
  "settings-jev-auto": { opened: true, steps: [rail("settings"), press('[data-settings-tab="jev"]'), shown('[data-row="jev-project"]')], focus: ".jev-auto-settings" },
  // An offered update is announced in the rail; its notice opens General at the one install button.
  "update-notice": { opened: true, update: "available", steps: [shown(".app-update-notice button")] },
  "settings-update": { opened: true, update: "available", steps: [shown(".app-update-notice button"), press(".app-update-notice button"), shown("#app-update-install")] },
  "settings-cli-manual": { opened: true, cliPath: "needs-shell-setup", steps: [rail("settings"), shown('.cli-path-settings[data-cli-path="needs-shell-setup"]')], focus: ".version-settings" },
  "unopened-settings-jev": { opened: false, steps: [rail("settings"), press('[data-settings-tab="jev"]'), shown(".jev-auto-settings")] },
  "settings-gemini-connected": { opened: true, bridge: "connected", steps: [rail("settings"), press('[data-settings-tab="gemini"]'), shown('.bridge-setup[data-setup-phase="ready"]')] },
  "tools-approved": { opened: true, jev: "approved", steps: [...toTools, shown('[data-row="approvals"] .status-chip')] },
  "jev-features": {
    opened: true,
    steps: [...toTools, press("#project-tool-jev-manage"), shown(".jev-scopes")],
    focus: "#project-tool-jev-controls",
  },
  "jev-preview": {
    opened: true,
    steps: [
      ...toTools, press("#project-tool-jev-manage"), shown(".jev-scopes"),
      press("#jev-scope-impact"), press("#jev-scope-difficulty"), press("#jev-review"), shown(".jev-preview"),
    ],
    focus: ".jev-preview",
  },
};

async function run(): Promise<void> {
  const scenario = SCENARIOS[scenarioName];
  if (!scenario) throw new Error("unknown case: " + scenarioName);
  // A capture runner sizes the window first, then lets the app start (?hold).
  if (params.has("hold")) {
    while (!(window as { oahHarnessGo?: boolean }).oahHarnessGo) await sleep(20);
  }
  const root = document.getElementById("root");
  if (!root) throw new Error("root element missing");
  createRoot(root).render(
    <StrictMode>
      <App
        transport={createSyntheticTransport({
          opened: scenario.opened,
          map: scenario.map,
          holdMap: scenario.holdMap,
          ranking: scenario.ranking,
          pluginChecks: scenario.pluginChecks,
          wiki: scenario.wiki,
          wikiImport: scenario.wikiImport,
          impactQuery: scenario.impactQuery,
          activity: scenario.activity,
          graphOpen: scenario.graphOpen,
          update: scenario.update,
          cliPath: scenario.cliPath,
          jev: scenario.jev,
          bridge: scenario.bridge,
          theme,
          language,
        })}
      />
    </StrictMode>,
  );
  await until(() => one(".roster-item") ?? one(".roster-note"), "the agent roster");
  await sleep(120);
  for (const step of scenario.steps) await step();
  await sleep(200);
  if (scenario.focus) one(scenario.focus)?.scrollIntoView({ block: "start" });
  await sleep(60);
}

run().then(
  () => {
    document.documentElement.dataset.harness = "ready";
  },
  (error: unknown) => {
    document.documentElement.dataset.harness = "error";
    document.documentElement.dataset.harnessError = error instanceof Error ? error.message : String(error);
  },
);
