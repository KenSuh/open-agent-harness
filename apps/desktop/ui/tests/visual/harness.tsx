// 한국어: 시각 기준선 하니스 — 합성 응답만 쓰는 가짜 전송 계층으로 앱을 띄우고 URL 의 사례 이름대로 화면 상태를 만든다 (운영 번들에 포함되지 않음).
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "../../src/App";
import "../../src/styles.css";
import type { AgentStatusDto, Theme } from "../../src/contract";
import { createFakeTransport, sampleSettings, type FakeTransport } from "../support/fakeTransport";
import {
  syntheticAgentList,
  syntheticOpenCodeChecked,
  syntheticProjects,
  syntheticTools,
  syntheticWikiIndexStatus,
  syntheticWikiOverview,
  syntheticWikiSearch,
  syntheticWorkflow,
} from "../support/synthetic";

const params = new URLSearchParams(window.location.search);
const scenarioName = params.get("case") ?? "unopened";
const theme = (params.get("theme") ?? "light") as Theme;
const language = params.get("lang") ?? "auto";

type MapCard = keyof typeof syntheticTools;

function transportFor(opened: boolean, map: MapCard): FakeTransport {
  const t = createFakeTransport({ project: opened ? syntheticProjects.web : null });
  let agents: AgentStatusDto[] = syntheticAgentList;
  t.agents = agents;
  const ui = { theme, quick_start_dismissed: opened, language };
  t.override.settingsGet = async () => ({ ...sampleSettings, ui });
  t.override.startAgentsProbe = async (req, onEvent) => {
    if (req.opencode_details) agents = agents.map((agent) => (agent.id === "opencode" ? syntheticOpenCodeChecked : agent));
    t.agents = agents;
    queueMicrotask(() => onEvent({ event: "done", data: agents }));
    return "probe";
  };
  t.override.sectionsShow = async () => syntheticWorkflow;
  t.override.workflowStatus = async () => syntheticWorkflow.banner;
  t.override.rulesCheck = async () => syntheticWorkflow.rules;
  t.override.projectToolsStatus = async (req) => ({ ...syntheticTools[map], project_id: req.project_id });
  t.override.projectWikiOverview = async (req) => ({ ...syntheticWikiOverview, project_id: req.project_id });
  t.override.projectWikiSearch = async (req) => ({ ...syntheticWikiSearch, project_id: req.project_id });
  t.override.startWikiIndex = async (req, onEvent) => {
    const data = { ...syntheticWikiIndexStatus, project_id: req.project_id, action: req.input.action };
    queueMicrotask(() => onEvent({ event: "done", data }));
    return "wiki-index";
  };
  return t;
}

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

const rail = (label: RegExp) => press(label, ".rail-item");
const toTools: Step[] = [rail(/Team Workflow/), shown(".project-tools .tool-card")];
const agent = (name: RegExp): Step[] => [press(name, ".roster-item"), shown(".agent-card")];

interface Scenario {
  opened: boolean;
  map?: MapCard;
  steps: Step[];
  /** What the capture should start at. */
  focus?: string;
}

const SCENARIOS: Record<string, Scenario> = {
  unopened: { opened: false, steps: [] },
  "unopened-workflow": { opened: false, steps: [rail(/Team Workflow/)] },
  workflow: { opened: true, steps: [rail(/Team Workflow/), shown(".section-cards")] },
  tools: { opened: true, steps: toTools, focus: ".project-tools" },
  "wiki-search": {
    opened: true,
    steps: [...toTools, press("#project-wiki-open"), fill("#project-wiki-query", "출시"), shown(".wiki-search-status")],
    focus: ".wiki-panel",
  },
  "wiki-index": {
    opened: true,
    steps: [...toTools, press(".wiki-index-toggle"), shown(".wiki-index-state")],
    focus: ".wiki-index",
  },
  "map-build": { opened: true, map: "noMap", steps: [...toTools, press(/Build Impact Map/)], focus: ".project-tools" },
  "map-graphify": { opened: true, map: "mapFound", steps: [...toTools, press(/Check Graphify/)], focus: ".project-tools" },
  "tool-editor": {
    opened: true,
    steps: [...toTools, press("#project-tool-edit-impact-map"), shown(".tool-settings .tool-fields")],
    focus: ".project-tools",
  },
  agents: { opened: true, steps: [...agent(/Claude Code/), press(/All agents/, ".link-button")] },
  "agent-claude": { opened: true, steps: agent(/Claude Code/) },
  "agent-gemini": { opened: true, steps: agent(/Gemini CLI/) },
  "agent-opencode": { opened: true, steps: agent(/OpenCode/) },
  "agent-opencode-checked": { opened: true, steps: [...agent(/OpenCode/), press(/Check OpenCode details/)] },
  settings: { opened: true, steps: [rail(/Settings/)] },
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
      <App transport={transportFor(scenario.opened, scenario.map ?? "mapFound")} />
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
